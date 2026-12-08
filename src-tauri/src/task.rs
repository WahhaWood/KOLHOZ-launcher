//! A task of the launcher (an install, the game) and the child process it runs: events to the window,
//! cancelling, the child's output line by line.
use serde_json::Value;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Sends an event to the window: `log` (a line), `step` (what setup is doing), `progress`, `signin`.
pub type Emit = Arc<dyn Fn(&str, Value) + Send + Sync>;
/// The running child of a task, so it can be cancelled.
pub type Slot = Mutex<Option<Child>>;

/// Runs a blocking call (a connection, a request) on its own thread and waits for it in short steps,
/// so a cancel is felt at once; the abandoned call finishes on its own and is dropped.
pub fn interruptible<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    loop {
        check_cancel()?;
        match rx.recv_timeout(Duration::from_millis(30)) {
            Ok(v) => return Ok(v),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return Err("Загрузка оборвалась".into()),
        }
    }
}

/// One read of a download whose socket has a short read timeout: timeouts only give a chance to
/// notice a cancel. A stall longer than the caller's deadline is an error.
pub fn read_chunk(reader: &mut impl Read, buf: &mut [u8], last_data: &mut std::time::Instant, stall: Duration) -> Result<usize, String> {
    loop {
        check_cancel()?;
        match reader.read(buf) {
            Ok(n) => {
                *last_data = std::time::Instant::now();
                return Ok(n);
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => {
                if last_data.elapsed() > stall {
                    return Err("Загрузка оборвалась".into());
                }
            }
            Err(_) => return Err("Загрузка оборвалась".into()),
        }
    }
}

/// Set by `cancel`: steps that run no child (downloads, the gaps between commands) watch it.
static CANCELLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn reset_cancel() {
    CANCELLED.store(false, std::sync::atomic::Ordering::SeqCst);
}

pub fn check_cancel() -> Result<(), String> {
    if CANCELLED.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("Отменено".into());
    }
    Ok(())
}

fn pump(mut pipe: impl Read + Send + 'static, emit: Emit, last: Arc<Mutex<String>>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut line = Vec::new();
        loop {
            let n = match pipe.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            for &b in &buf[..n] {
                if b != b'\n' && b != b'\r' {
                    line.push(b);
                    continue;
                }
                let text = String::from_utf8_lossy(&line).trim().to_string();
                line.clear();
                if text.is_empty() {
                    continue;
                }
                emit("log", Value::String(text.clone()));
                *last.lock().unwrap() = text;
            }
        }
    })
}

/// Runs `command` with its output going to the window line by line, the child in `slot` until it ends (taking it
/// out, see `cancel`, ends the run); gives the last line printed. On Windows the child gets no console window.
pub fn run_command(mut command: Command, slot: &Slot, emit: &Emit) -> Result<String, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console for java.exe; CREATE_NEW_PROCESS_GROUP: a stray Ctrl+C event cannot end it.
        command.creation_flags(0x0800_0000 | 0x0000_0200);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let last = Arc::new(Mutex::new(String::new()));
    let readers = [
        pump(child.stdout.take().unwrap(), emit.clone(), last.clone()),
        pump(child.stderr.take().unwrap(), emit.clone(), last.clone()),
    ];
    *slot.lock().unwrap() = Some(child);
    let status = loop {
        std::thread::sleep(Duration::from_millis(30));
        let mut guard = slot.lock().unwrap();
        let Some(child) = guard.as_mut() else {
            return Err("Отменено".into());
        };
        if check_cancel().is_err() {
            let _ = child.kill();
            let _ = child.wait();
            *guard = None;
            return Err("Отменено".into());
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            *guard = None;
            break status;
        }
    };
    for r in readers {
        let _ = r.join();
    }
    let last = last.lock().unwrap().clone();
    if status.success() {
        return Ok(last);
    }
    Err(if last.is_empty() { format!("Команда завершилась с кодом {status}") } else { last })
}

pub fn cancel(slot: &Slot) {
    CANCELLED.store(true, std::sync::atomic::Ordering::SeqCst);
    if let Some(mut child) = slot.lock().unwrap().take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Bytes the files under `dir` take.
pub fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}
