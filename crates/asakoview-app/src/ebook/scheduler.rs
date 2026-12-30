//! 订阅归窗口持有，异步加载只持有请求编号。最后一位读者离开时，即使
//! 加载 future 仍在等待，队列也会立刻撤单；全应用只有一个排版工作线程。
use super::*;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) type Reply = async_channel::Receiver<Result<PathBuf>>;
type Sender = async_channel::Sender<Result<PathBuf>>;
#[derive(Default)]
pub(super) struct Subscription(Arc<AtomicBool>);
#[derive(Clone)]
pub(crate) struct Request(Arc<AtomicBool>);

#[derive(Default)]
pub(super) struct Stop {
    cancelled: AtomicBool,
    pub tree: Mutex<Option<process::Tree>>,
}
impl Stop {
    pub fn check(&self) -> Result<()> {
        ensure!(!self.cancelled.load(Ordering::Acquire), tr("取消"));
        Ok(())
    }
    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        lock(&self.tree).take();
    }
}
pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(PartialEq)]
struct Key {
    path: PathBuf,
    version: u64,
    cache: PathBuf,
    comic: bool,
}
pub(super) type Converter = fn(&Path, &Path, &Path, &Stop) -> Result<()>;
struct Work {
    convert: Converter,
    key: Key,
    source: PathBuf,
    cache: PathBuf,
    version: u64,
    stop: Stop,
}
struct Entry {
    work: Arc<Work>,
    readers: Vec<(Arc<AtomicBool>, Sender)>,
}
struct Queue {
    // 退出时还可能有请求在后台读文件信息；关队列和取消已有任务必须共用同一把锁。
    shutting_down: bool,
    running: bool,
    jobs: VecDeque<Entry>,
}
static QUEUE: Mutex<Queue> = Mutex::new(Queue {
    shutting_down: false,
    running: false,
    jobs: VecDeque::new(),
});
impl Subscription {
    pub fn handle(&self) -> Request {
        Request(self.0.clone())
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
        let mut queue = lock(&QUEUE);
        queue.jobs.retain_mut(|entry| {
            entry.readers.retain(|(id, _)| !Arc::ptr_eq(id, &self.0));
            if entry.readers.is_empty() {
                entry.work.stop.cancel();
                false
            } else {
                true
            }
        });
    }
}
pub(crate) fn shutdown() {
    let mut queue = lock(&QUEUE);
    queue.shutting_down = true;
    for entry in queue.jobs.drain(..) {
        entry.work.stop.cancel();
    }
}
impl Request {
    pub(crate) fn submit(&self, path: &Path, cache: &Path) -> Result<Reply> {
        self.submit_with(path, cache, convert)
    }
    fn submit_with(&self, path: &Path, cache: &Path, convert: Converter) -> Result<Reply> {
        let source = std::path::absolute(path)?;
        let (tx, rx) = async_channel::bounded(1);
        if let Some(copy) = cached(&source, cache)? {
            let _ = tx.try_send(Ok(copy));
            return Ok(rx);
        }
        fs::create_dir_all(cache)?;
        let path = source.canonicalize()?;
        let info = fs::metadata(&source)?;
        let version = identity_for(&source, &info)?;
        let key = Key {
            version: identity_for(&path, &info)?,
            path,
            cache: cache.canonicalize()?,
            comic: is_comic(&source),
        };
        let mut queue = lock(&QUEUE);
        ensure!(
            !queue.shutting_down && !self.0.load(Ordering::Acquire),
            tr("取消")
        );
        let reader = (self.0.clone(), tx);
        if let Some(entry) = queue.jobs.iter_mut().find(|e| e.work.key == key) {
            entry.readers.push(reader);
        } else {
            let work = Arc::new(Work {
                convert,
                key,
                source,
                cache: cache.to_owned(),
                version,
                stop: Stop::default(),
            });
            queue.jobs.push_back(Entry {
                work,
                readers: vec![reader],
            });
        }
        if !queue.running {
            if let Err(e) = std::thread::Builder::new()
                .name("ebook-layout".into())
                .spawn(worker)
            {
                queue.jobs.pop_back();
                return Err(e.into());
            }
            queue.running = true;
        }
        Ok(rx)
    }
}
fn worker() {
    loop {
        let work = {
            let mut q = lock(&QUEUE);
            let Some(first) = q.jobs.front() else {
                q.running = false;
                return;
            };
            first.work.clone()
        };
        // 重型转换和 PDF 校验在锁外；取消后同键新任务绝不能接到旧结果。
        let result = std::panic::catch_unwind(|| {
            generate(
                &work.source,
                &work.cache,
                work.version,
                &work.stop,
                work.convert,
            )
        })
        .unwrap_or_else(|_| Err(anyhow::anyhow!(tr("未生成有效书页"))));
        let mut q = lock(&QUEUE);
        if q.jobs.front().is_some_and(|e| Arc::ptr_eq(&e.work, &work))
            && let Some(entry) = q.jobs.pop_front()
        {
            for (_, tx) in entry.readers {
                let answer = match &result {
                    Ok(path) => Ok(path.clone()),
                    Err(e) if e.is::<MissingConverter>() => Err(MissingConverter.into()),
                    Err(e) => Err(anyhow::anyhow!("{e:#}")),
                };
                let _ = tx.try_send(answer);
            }
        }
    }
}

#[test]
fn shared_failure_queue_and_last_subscriber_cancel() -> Result<()> {
    use std::time::{Duration, Instant};
    fn broken(source: &Path, output: &Path, _: &Path, stop: &Stop) -> Result<()> {
        // 每次实际启动只允许创建一次；写伪 PDF 后等待测试释放，以稳定复现并发。
        fs::File::create_new(source.with_extension("started"))?;
        let start = Instant::now();
        while !source.with_extension("release").exists() {
            stop.check()?;
            ensure!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        fs::write(output, "not a PDF")?;
        Ok(())
    }
    let dir = tempfile::tempdir()?;
    let first = dir.path().join("a.epub");
    let second = dir.path().join("b.epub");
    fs::write(&first, "A")?;
    fs::write(&second, "B")?;
    let cache = dir.path().join("cache");
    let add = |path: &Path| -> Result<_> {
        let sub = Subscription::default();
        let res = sub.handle().submit_with(path, &cache, broken)?;
        Ok((sub, res))
    };
    let (one, rx1) = add(&first)?;
    let (_two, rx2) = add(&first)?;
    let (_three, rx3) = add(&first)?;
    let (queued, rx4) = add(&second)?;
    let start = Instant::now();
    while !first.with_extension("started").exists() {
        ensure!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(one);
    drop(queued);
    assert!(rx1.recv_blocking().is_err() && rx4.recv_blocking().is_err());
    assert!(!second.with_extension("started").exists());
    fs::write(first.with_extension("release"), "")?;
    let failure = rx2.recv_blocking()?.unwrap_err();
    assert_eq!(
        failure.to_string(),
        rx3.recv_blocking()?.unwrap_err().to_string()
    );
    assert!(cached(&first, &cache)?.is_none());
    let (last, rx) = add(&second)?;
    while !second.with_extension("started").exists() {
        ensure!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(last);
    assert!(rx.recv_blocking().is_err());
    assert!(cached(&second, &cache)?.is_none());
    Ok(())
}
