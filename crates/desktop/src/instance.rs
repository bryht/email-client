//! 单实例：正常启动时同一配置目录只运行一份 Letterdesk。已有一份在运行（例如缩在托盘中）时，
//! 新启动的进程请它把窗口显示出来，然后退出。
//!
//! 第一份进程持有配置目录中 `instance.lock` 的文件锁，并在本机回环地址的随机端口上等待，
//! 端口写在 `instance.port`。后来的进程拿不到锁，就连上这个端口发送 `show`。
//! 进程退出时系统自动释放文件锁，不会留下需要清理的状态。
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const LOCK: &str = "instance.lock";
const PORT: &str = "instance.port";
const SHOW: &str = "show";

/// 启动时的结果。
pub enum Start {
    /// 这是第一份：保持 `Guard` 直到进程退出。
    First(Guard),
    /// 已有一份在运行，并已请它显示窗口。
    AlreadyRunning,
}

/// 持有文件锁；释放（进程退出）后其他进程可以启动。
pub struct Guard {
    _lock: File,
}

type Channel = (UnboundedSender<()>, Mutex<Option<UnboundedReceiver<()>>>);

fn channel() -> &'static Channel {
    static CHANNEL: OnceLock<Channel> = OnceLock::new();
    CHANNEL.get_or_init(|| {
        let (tx, rx) = unbounded();
        (tx, Mutex::new(Some(rx)))
    })
}

/// 只能取一次：由界面根组件持有，每收到一次说明有人再次启动了程序。
pub fn take_show_receiver() -> Option<UnboundedReceiver<()>> {
    channel().1.lock().ok()?.take()
}

/// `show_existing` 为假时（例如开机自启又遇到已在运行）只退出，不唤出已有窗口。
pub fn acquire(dir: &Path, show_existing: bool) -> Result<Start, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK))
        .map_err(|e| e.to_string())?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            if show_existing {
                ask_to_show(dir)?;
            }
            return Ok(Start::AlreadyRunning);
        }
        Err(std::fs::TryLockError::Error(e)) => return Err(e.to_string()),
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    std::fs::write(dir.join(PORT), port.to_string()).map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if read_request(stream) {
                let _ = channel().0.unbounded_send(());
            }
        }
    });
    Ok(Start::First(Guard { _lock: lock }))
}

/// 只接受一行 `show`；其他内容（例如本机其他程序误连）忽略。
fn read_request(stream: TcpStream) -> bool {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut line = String::new();
    let mut reader = BufReader::new(std::io::Read::take(stream, 64));
    reader.read_line(&mut line).is_ok() && line.trim_end() == SHOW
}

fn ask_to_show(dir: &Path) -> Result<(), String> {
    let port: u16 = std::fs::read_to_string(dir.join(PORT))
        .map_err(|e| e.to_string())?
        .trim()
        .parse()
        .map_err(|_| {
            crate::lang::tr("instance.port 内容无效", "instance.port is invalid").to_owned()
        })?;
    let mut stream =
        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), Duration::from_secs(2))
            .map_err(|e| e.to_string())?;
    stream
        .write_all(format!("{SHOW}\n").as_bytes())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 等待后台线程转发显示请求。
    fn received(rx: &mut UnboundedReceiver<()>) -> bool {
        for _ in 0..50 {
            if rx.try_recv().is_ok() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    #[test]
    fn a_second_start_asks_the_first_to_show_its_window() {
        let dir = tempfile::tempdir().unwrap();
        let mut shown = take_show_receiver().unwrap();
        let Start::First(guard) = acquire(dir.path(), true).unwrap() else {
            panic!("第一份应取得锁");
        };
        assert!(matches!(
            acquire(dir.path(), true).unwrap(),
            Start::AlreadyRunning
        ));
        assert!(received(&mut shown));
        // 误连的内容不会唤出窗口。
        let port: u16 = std::fs::read_to_string(dir.path().join(PORT))
            .unwrap()
            .parse()
            .unwrap();
        TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .unwrap()
            .write_all(b"GET / HTTP/1.1\r\n\r\n")
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(shown.try_recv().is_err(), "不应收到第二次显示请求");
        // 第一份退出后可以重新启动。
        drop(guard);
        assert!(matches!(
            acquire(dir.path(), true).unwrap(),
            Start::First(_)
        ));
    }
}
