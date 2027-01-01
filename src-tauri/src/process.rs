//! 子进程管理（T02 / 架构 §8.4）：命令构造、GBK->UTF-8 输出解码、
//! Windows Job Object 绑定实现真正的进程树取消；非 Windows 退化为 kill。

use crate::errors::{AppError, AppResult};
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 取消信号（供子进程读取/终止）。
pub type CancelFlag = Arc<AtomicBool>;

/// 子进程句柄，携带 Windows Job Object（用于杀整棵树）。
pub struct ManagedChild {
    pub child: Child,
    #[cfg(windows)]
    job: Option<windows_job::JobObject>,
}

impl ManagedChild {
    /// 终止进程树。
    pub fn kill_tree(&mut self) -> AppResult<()> {
        #[cfg(windows)]
        {
            if let Some(job) = self.job.as_ref() {
                let _ = job.terminate();
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        Ok(())
    }

    /// 等待退出并返回状态码。
    pub fn wait(mut self) -> AppResult<i32> {
        let status = self.child.wait()?;
        Ok(status.code().unwrap_or(-1))
    }

    /// 等待退出并一次性收集 stdout/stderr（P1-1 wait_loop 使用）。
    /// 消费 self；child 被 move 后 job 字段在作用域结束时析构，覆盖整个等待期（Windows KILL_ON_JOB_CLOSE 语义）。
    pub fn wait_with_output(self) -> AppResult<std::process::Output> {
        let output = self.child.wait_with_output()?;
        Ok(output)
    }

    /// 读 stdout 到 UTF-8 字符串（UTF-8 优先，GBK 兜底）。
    pub fn stdout_string(mut self) -> AppResult<String> {
        let mut buf = Vec::new();
        if let Some(mut out) = self.child.stdout.take() {
            let _ = out.read_to_end(&mut buf);
        }
        let _ = self.child.wait();
        Ok(decode_utf8_or_gbk(&buf))
    }
}

/// 等待任务放入 tokio 阻塞池（无运行时回落 std 线程，便于单测/工具直接调用）。
/// P1-1：带超时的短命令捕获（doctor 12s / nvidia-smi 6s / version 5s / PowerShell 4s）。
///
/// 与旧 hw.rs 实现的关键差异：
/// - 复用 `spawn_managed`（Windows Job Object），超时分支主动 `kill_tree()` 杀整棵树，消除孤儿进程；
/// - 子进程句柄放 `Arc<Mutex<Option<ManagedChild>>>`，等待线程与超时分支共享，可安全 kill；
/// - 等待任务走 `tokio::task::spawn_blocking` 池化（无运行时回落 std 线程），消除每条命令新建 OS 线程；
/// - 错误语义不变：超时仍返回 `AppError::Other("子进程执行超时")`。
///
/// B15：spawn 后立即用独立读线程持续抽干 stdout/stderr，避免 >64KB 输出填满管道导致子进程阻塞、
/// 最终被误判为超时；退出后先关闭 Job Object（终止残留子孙进程、释放管道写端）再收齐输出。
pub fn run_capture_limited(
    program: &str,
    args: &[String],
    env: &HashMap<String, String>,
    timeout: Duration,
) -> AppResult<(i32, String, String)> {
    run_capture_limited_cancellable(program, args, env, timeout, None)
}

/// 可取消版本：每约 100ms 轮询一次取消标志，取消时杀整棵进程树并返回 `AppError::Cancelled`。
/// 供 winget 等可能长时间运行的阻塞命令使用，避免线程被占用且无法取消。
pub fn run_capture_cancellable(
    program: &str,
    args: &[String],
    env: &HashMap<String, String>,
    cancel: Option<&AtomicBool>,
) -> AppResult<(i32, String, String)> {
    run_capture_limited_cancellable(program, args, env, Duration::from_secs(30 * 60), cancel)
}

pub fn run_capture_limited_cancellable(
    program: &str,
    args: &[String],
    env: &HashMap<String, String>,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> AppResult<(i32, String, String)> {
    let mut managed_child = spawn_managed(program, args, None, env)?;
    let stdout_pipe = managed_child.child.stdout.take();
    let stderr_pipe = managed_child.child.stderr.take();
    let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
    let (err_tx, err_rx) = mpsc::channel::<Vec<u8>>();
    match stdout_pipe {
        Some(mut pipe) => {
            spawn_wait(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                let _ = out_tx.send(buf);
            });
        }
        None => {
            let _ = out_tx.send(Vec::new());
        }
    }
    match stderr_pipe {
        Some(mut pipe) => {
            spawn_wait(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                let _ = err_tx.send(buf);
            });
        }
        None => {
            let _ = err_tx.send(Vec::new());
        }
    }

    let managed: Arc<Mutex<Option<ManagedChild>>> = Arc::new(Mutex::new(Some(managed_child)));
    let (exit_tx, exit_rx) = mpsc::channel::<AppResult<i32>>();
    let shared = managed.clone();
    spawn_wait(move || {
        let result = loop {
            let state = match shared.lock() {
                Ok(mut guard) => match guard.as_mut() {
                    Some(child) => match child.child.try_wait() {
                        Ok(Some(status)) => break Ok(status.code().unwrap_or(-1)),
                        Ok(None) => 0u8,
                        Err(e) => break Err(AppError::Other(e.to_string())),
                    },
                    None => break Err(AppError::Other("子进程已终止".to_string())),
                },
                Err(_) => break Err(AppError::Other("子进程锁失败".to_string())),
            };
            let _ = state;
            std::thread::sleep(Duration::from_millis(10));
        };
        let _ = exit_tx.send(result);
    });

    let deadline = Instant::now() + timeout;
    let kill_tree = |managed: &Arc<Mutex<Option<ManagedChild>>>| {
        if let Ok(mut guard) = managed.lock() {
            if let Some(child) = guard.as_mut() {
                let _ = child.kill_tree();
            }
            *guard = None;
        }
    };
    let exit_result = loop {
        if cancel.map(|c| c.load(Ordering::SeqCst)).unwrap_or(false) {
            kill_tree(&managed);
            return Err(AppError::Cancelled);
        }
        let now = Instant::now();
        if now >= deadline {
            // 超时：杀整棵进程树（Windows Job Object / 非 Windows child.kill），释放管道与读取线程。
            kill_tree(&managed);
            return Err(AppError::Other("子进程执行超时".to_string()));
        }
        // 短切片等待，保证取消信号最迟约 100ms 内生效。
        let slice = (deadline - now).min(Duration::from_millis(100));
        match exit_rx.recv_timeout(slice) {
            Ok(result) => break result,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(AppError::Other("子进程通道关闭".to_string()));
            }
        }
    };
    // 子进程已退出：取出并释放 ManagedChild，Job Object Drop 会终止仍占用管道的子孙进程。
    if let Ok(mut guard) = managed.lock() {
        let _ = guard.take();
    }
    let code = exit_result?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    let drain_timeout = remaining.max(Duration::from_millis(500)).min(Duration::from_secs(2));
    let stdout = out_rx.recv_timeout(drain_timeout).unwrap_or_default();
    let stderr = err_rx.recv_timeout(drain_timeout).unwrap_or_default();
    Ok((
        code,
        decode_utf8_or_gbk(&stdout),
        decode_utf8_or_gbk(&stderr),
    ))
}

/// 等待任务放入 tokio 阻塞池（无运行时回落 std 线程，便于单测/工具直接调用）。
fn spawn_wait<F: FnOnce() + Send + 'static>(f: F) {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            handle.spawn_blocking(f);
        }
        Err(_) => {
            std::thread::spawn(f);
        }
    }
}

/// 解码子进程输出字节：UTF-8 优先失败回退 CP936（等价 Python subprocess errors=replace + GBK 兜底）。
pub fn decode_utf8_or_gbk(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => {
            let (cow, _, _) = encoding_rs::GBK.decode(bytes);
            cow.into_owned()
        }
    }
}

/// 构造 tela CLI 运行环境（等价 app.py::_tela_runtime_env + §8.4）。
pub fn tela_runtime_env(
    models_dir: &str,
    comfyui_fallback: bool,
    extra: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut env: HashMap<String, String> = HashMap::new();
    env.insert("TELA_PREVIEW_PROTO".into(), "ansi".into());
    env.insert("TERM".into(), "xterm-256color".into());
    env.insert("NO_COLOR".into(), String::new());
    env.insert("CUDA_DEVICE_ORDER".into(), "PCI_BUS_ID".into());
    if !models_dir.trim().is_empty() {
        env.insert("TELA_MODELS".into(), models_dir.trim().to_string());
    }
    if !comfyui_fallback {
        env.insert("COMFYUI_MODELS".into(), "off".into());
    }
    for (k, v) in extra {
        env.insert(k.clone(), v.clone());
    }
    env
}

/// 启动一个可取消子进程（绑定 Job Object）。
pub fn spawn_managed(
    program: &str,
    args: &[String],
    cwd: Option<&Path>,
    env: &HashMap<String, String>,
) -> AppResult<ManagedChild> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    windows_no_window(&mut cmd);
    let child = cmd.spawn()?;

    #[cfg(windows)]
    let job = windows_job::JobObject::attach_child(&child).ok();
    #[cfg(not(windows))]
    let _ = &child;

    Ok(ManagedChild {
        child,
        #[cfg(windows)]
        job,
    })
}

/// 同步运行命令并返回解码后的 stdout（短命令，如 doctor / ffprobe / 单次 ffmpeg 处理）。
/// B15：附带 30 分钟兜底超时（超时杀进程树），避免异常工具挂死导致调用线程永久阻塞。
pub fn run_capture(
    program: &str,
    args: &[String],
    env: &HashMap<String, String>,
) -> AppResult<(i32, String, String)> {
    run_capture_limited(program, args, env, Duration::from_secs(30 * 60))
}

/// P2-3：检查工具是否在 PATH 中可用（等价 find_tool），改为 PATH 文件扫描，不实际执行程序。
/// 改前：每次执行 `<name>.exe --version`（最多 2 子进程/次）；改后：仅 PATH 目录 is_file 检查（0 子进程）。
/// 少数需确认版本的调用点（如 winget/python）保留显式 --version 调用，不受此函数影响。
pub fn find_tool(name: &str) -> Option<String> {
    // 候选文件名：Windows 下优先带 .exe，其次原名；非 Windows 仅原名。
    let mut candidates: Vec<String> = Vec::new();
    if cfg!(windows) && !name.to_ascii_lowercase().ends_with(".exe") {
        candidates.push(format!("{}.exe", name));
    }
    candidates.push(name.to_string());

    // 含路径分隔符时直接判定该文件（不做 PATH 扫描）。
    if name.contains('/') || name.contains('\\') {
        return candidates
            .into_iter()
            .find(|c| Path::new(c).is_file());
    }

    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            for candidate in &candidates {
                let full = dir.join(candidate);
                if full.is_file() {
                    return Some(full.to_string_lossy().to_string());
                }
            }
        }
    }
    None
}

#[cfg(windows)]
fn windows_no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
fn windows_no_window(_cmd: &mut Command) {}

/// Windows Job Object 封装（编译期条件隔离，保证跨平台 cargo check）。
#[cfg(windows)]
mod windows_job {
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    pub struct JobObject {
        handle: HANDLE,
    }

    impl JobObject {
        pub fn attach_child(child: &Child) -> std::io::Result<Self> {
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const std::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 {
                    let err = std::io::Error::last_os_error();
                    CloseHandle(handle);
                    return Err(err);
                }
                let assigned = AssignProcessToJobObject(handle, child.as_raw_handle() as HANDLE);
                if assigned == 0 {
                    let err = std::io::Error::last_os_error();
                    CloseHandle(handle);
                    return Err(err);
                }
                Ok(JobObject { handle })
            }
        }

        pub fn terminate(&self) -> std::io::Result<()> {
            unsafe {
                let ok = TerminateJobObject(self.handle, 1);
                if ok == 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            }
        }
    }

    impl Drop for JobObject {
        fn drop(&mut self) {
            unsafe {
                use windows_sys::Win32::Foundation::CloseHandle;
                let _ = TerminateJobObject(self.handle, 1);
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// 从 CancelFlag 构造（便于跨模块传递）。
pub fn cancel_flag() -> CancelFlag {
    Arc::new(AtomicBool::new(false))
}

/// 检查取消标志。
pub fn is_cancelled(flag: &CancelFlag) -> bool {
    flag.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_limited_fast_command_returns_output() {
        // 快速命令：正常返回，无超时。
        #[cfg(windows)]
        let (program, args) = (
            "cmd".to_string(),
            vec!["/C".to_string(), "echo p1-ok".to_string()],
        );
        #[cfg(not(windows))]
        let (program, args) = (
            "echo".to_string(),
            vec!["p1-ok".to_string()],
        );
        let result = run_capture_limited(&program, &args, &HashMap::new(), Duration::from_secs(5));
        assert!(result.is_ok(), "fast command must succeed: {:?}", result.err());
        let (code, stdout, _) = result.unwrap();
        assert_eq!(code, 0);
        assert!(stdout.contains("p1-ok"), "stdout must carry command output: {}", stdout);
    }

    #[test]
    fn capture_limited_timeout_returns_exact_error() {
        // P1-1 关键回归点：慢命令超时必须返回「子进程执行超时」错误语义（逐字不变）。
        #[cfg(windows)]
        let (program, args) = (
            "cmd".to_string(),
            vec!["/C".to_string(), "ping -n 30 127.0.0.1 >nul".to_string()],
        );
        #[cfg(not(windows))]
        let (program, args) = (
            "sleep".to_string(),
            vec!["30".to_string()],
        );
        let t0 = std::time::Instant::now();
        let result = run_capture_limited(&program, &args, &HashMap::new(), Duration::from_millis(500));
        let elapsed = t0.elapsed();
        match result {
            Err(AppError::Other(msg)) => assert_eq!(msg, "子进程执行超时", "超时错误串必须逐字不变"),
            other => panic!("slow command must time out, got {:?}", other.map(|v| v.0)),
        }
        assert!(elapsed < Duration::from_secs(3), "超时分支应及时返回而非等待子进程自然结束: {:?}", elapsed);
    }

    #[test]
    fn cancellable_capture_stops_quickly_and_returns_cancelled() {
        #[cfg(windows)]
        let (program, args) = (
            "cmd".to_string(),
            vec!["/C".to_string(), "ping -n 30 127.0.0.1 >nul".to_string()],
        );
        #[cfg(not(windows))]
        let (program, args) = ("sleep".to_string(), vec!["30".to_string()]);
        let flag = Arc::new(AtomicBool::new(false));
        let setter = flag.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            setter.store(true, Ordering::SeqCst);
        });
        let t0 = Instant::now();
        let result = run_capture_cancellable(&program, &args, &HashMap::new(), Some(flag.as_ref()));
        assert!(matches!(result, Err(AppError::Cancelled)), "cancelled capture must return Cancelled: {:?}", result.map(|v| v.0));
        assert!(t0.elapsed() < Duration::from_secs(3), "cancel must take effect quickly: {:?}", t0.elapsed());
    }

    #[test]
    fn b15_large_pipe_output_does_not_deadlock() {
        // 子进程 stdout 超过 OS 管道缓冲区（~64KB）时必须持续抽干，不得死锁到超时。
        #[cfg(windows)]
        let (program, args) = (
            "cmd".to_string(),
            vec![
                "/C".to_string(),
                "for /l %i in (1,1,30000) do @echo 01234567890123456789012345678901234567890123456789".to_string(),
            ],
        );
        #[cfg(not(windows))]
        let (program, args) = (
            "sh".to_string(),
            vec!["-c".to_string(), "yes 0123456789012345678901234567890123456789 | head -n 30000".to_string()],
        );
        let t0 = std::time::Instant::now();
        let result = run_capture_limited(&program, &args, &HashMap::new(), Duration::from_secs(20));
        let (code, stdout, _) = result.expect("large output command must not deadlock");
        assert_eq!(code, 0);
        assert!(stdout.len() > 1_000_000, "expected >1MB stdout, got {}", stdout.len());
        assert!(t0.elapsed() < Duration::from_secs(15), "large output should finish promptly");
    }
}
