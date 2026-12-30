//! 单写者只在第一次落笔时启动。每本书只保留首份基线和最后快照，不传递正文。
use super::*;
use std::{io::Write, sync::mpsc, thread};

#[derive(Debug)]
pub struct Failure {
    pub rescued: bool,
    pub detail: String,
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}
impl std::error::Error for Failure {}
type Reply = mpsc::Sender<Result<(), Failure>>;
enum Job {
    Change(Arc<Book>, Arc<Book>),
    Flush(Reply),
}
#[derive(Default)]
pub struct Writer {
    tx: Option<mpsc::Sender<Job>>,
    worker: Option<thread::JoinHandle<()>>,
    pub error: Option<String>,
    pub revision: std::cell::Cell<u64>,
}
impl Drop for Writer {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
fn rescue(book: &Book) -> anyhow::Result<PathBuf> {
    let mut temp = tempfile::Builder::new()
        .prefix("AsakoView-flow-")
        .suffix(".toml")
        .tempfile()?;
    temp.write_all(toml::to_string_pretty(book)?.as_bytes())?;
    temp.as_file().sync_all()?;
    Ok(temp.keep()?.1)
}
fn worker(root: &Path, rx: mpsc::Receiver<Job>, report: async_channel::Sender<Option<String>>) {
    let mut pending = HashMap::<PathBuf, (Arc<Book>, Arc<Book>)>::new();
    let mut last = None;
    let mut rescued = HashMap::<PathBuf, PathBuf>::new();
    while let Ok(mut job) = rx.recv() {
        let start = Instant::now();
        let mut reply = None;
        loop {
            match job {
                Job::Change(base, next) => {
                    rescued.remove(&next.file_key);
                    let item = pending
                        .entry(next.file_key.clone())
                        .or_insert_with(|| (base, next.clone()));
                    item.1 = next;
                }
                Job::Flush(tx) => {
                    reply = Some(tx);
                    break;
                }
            }
            let delay = Duration::from_millis(700)
                .saturating_sub(start.elapsed())
                .min(Duration::from_millis(140));
            if delay.is_zero() {
                break;
            }
            let Ok(next) = rx.recv_timeout(delay) else {
                break;
            };
            job = next;
        }
        let mut errors = Vec::new();
        let mut safe = true;
        pending.retain(|key, (base, next)| {
            if let Err(e) = next.save(root, base) {
                // 同一代写失败只生成一份救援文件；下一次真实修改后再重新导出。
                let copy = if let Some(path) = rescued.get(key).filter(|p| p.is_file()) {
                    Ok(path.clone())
                } else {
                    rescue(next).inspect(|path| {
                        rescued.insert(key.clone(), path.clone());
                    })
                };
                safe &= copy.is_ok();
                let detail = match copy {
                    Ok(path) => trf!("流式标注未保存，救援副本：{} · {}", path.display(), e),
                    Err(err) => trf!("流式标注写入和救援导出均失败：{} · {}", e, err),
                };
                errors.push(detail);
                true // 失败不能推进基线，下次写入或排空重试整批。
            } else {
                rescued.remove(key);
                false
            }
        });
        let error = (!errors.is_empty()).then(|| errors.join("\n"));
        if error != last {
            let _ = report.try_send(error.clone());
            last = error.clone();
        }
        if let Some(reply) = reply {
            let _ = reply.send(error.map_or(Ok(()), |detail| {
                Err(Failure {
                    detail,
                    rescued: safe,
                })
            }));
        }
    }
}
impl Writer {
    pub(super) fn start(cx: &mut App) -> Result<(), String> {
        if app(cx).flow_writer.tx.is_some() {
            return Ok(());
        }
        let root = app(cx)
            .data_dir
            .clone()
            .ok_or_else(|| tr("数据目录不可写或正在备份，请检查后重试").to_owned())?;
        let (tx, rx) = mpsc::channel();
        let (report, status) = async_channel::unbounded();
        let handle = thread::Builder::new()
            .name("flow-notes".into())
            .spawn(move || worker(&root, rx, report))
            .map_err(|e| e.to_string())?;
        let writer = &mut state(cx).flow_writer;
        writer.tx = Some(tx);
        writer.worker = Some(handle);
        cx.spawn(async move |cx| {
            while let Ok(error) = status.recv().await {
                cx.update(|cx| {
                    state(cx).flow_writer.error = error;
                    cx.refresh_windows();
                });
            }
        })
        .detach();
        Ok(())
    }
    pub(super) fn enqueue(&self, base: Arc<Book>, next: Arc<Book>) -> Result<(), String> {
        self.tx
            .as_ref()
            .unwrap()
            .send(Job::Change(base, next))
            .map_err(|_| tr("标注写入线程提前退出").to_owned())?;
        self.revision.set(self.revision.get() + 1);
        Ok(())
    }
    /// 屏障与写入共用 FIFO；备份可以把等待移到后台，不会让新请求越过快照。
    pub fn barrier(&self) -> impl FnOnce() -> anyhow::Result<()> + Send + use<> {
        let wait = self.tx.as_ref().map(|tx| {
            let (done, wait) = mpsc::channel();
            let _ = tx.send(Job::Flush(done));
            wait
        });
        move || {
            if let Some(wait) = wait {
                wait.recv()
                    .map_err(|_| anyhow::anyhow!(tr("标注写入线程提前退出")))??;
            }
            Ok(())
        }
    }
    pub fn flush(&self) -> anyhow::Result<()> {
        self.barrier()()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tail_barrier_merges_and_retries_from_original_base() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let key = root.join("example.fb2");
        let (tx, rx) = mpsc::channel();
        let (report, status) = async_channel::unbounded();
        let dir = root.to_owned();
        let mut w = Writer {
            worker: Some(thread::spawn(move || worker(&dir, rx, report))),
            tx: Some(tx),
            error: None,
            revision: Default::default(),
        };
        let mut book = Arc::new(Book::empty(&key, (5, 9)));
        std::fs::write(root.join(flow::DIR), "busy")?;
        for i in 1..25 {
            let base = book.clone();
            Arc::make_mut(&mut book)
                .marks
                .push(Mark::capture("abc", 0..2, i, Kind::Note, 12).unwrap());
            w.enqueue(base, book.clone()).unwrap();
        }
        let error = w.flush().unwrap_err();
        assert!(error.downcast_ref::<Failure>().unwrap().rescued);
        assert_eq!(w.revision.get(), 24);
        assert_eq!(w.flush().unwrap_err().to_string(), error.to_string());
        let msg = status.recv_blocking()?.unwrap();
        assert!(msg.contains(".toml"));
        if let Some(at) = msg.find("AsakoView-flow-") {
            let leaf = msg[at..].split(".toml").next().unwrap();
            std::fs::remove_file(std::env::temp_dir().join(format!("{leaf}.toml")))?;
        }
        std::fs::remove_file(root.join(flow::DIR))?;
        w.flush()?;
        assert_eq!(Book::load(root, &key)?.as_ref(), Some(book.as_ref()));
        assert_eq!(status.recv_blocking()?, None);
        w.tx.take();
        Ok(())
    }
}
