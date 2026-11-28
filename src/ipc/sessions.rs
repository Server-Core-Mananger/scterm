//! 后台会话注册表：一个会话持有若干窗格与若干已连接客户端。
//!
//! - **detach**：客户端断开只把自己从会话里摘掉，窗格继续跑（进程不杀）。
//! - **attach**：新客户端按会话 ID 接回来，服务端重放各窗格最近的输出，
//!   屏幕上看到的就是断开前的画面。
//! - **move**：把窗格搬到新建会话（标签拖出成新窗口用），输出泵的路由通过
//!   全局「窗格键 → 会话」表动态解析，搬完之后输出自动进新会话。
//!
//! 窗格键（`key`）是服务端分配的全局唯一值；客户端给的 `pane_id` 只在一个
//! 会话内有意义，避免两个窗口的 ID 撞车。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use crate::proto::{self, msg, FrameType};
use crate::term::conpty::{FrameSink, Pane};

use super::screen_sync::RemoteScreen;

/// 每个窗格保留的重放字节上限；超出后从最前面按整行丢弃。
const REPLAY_LIMIT: usize = 256 * 1024;

pub struct Session {
    pub id: u64,
    /// `pane_id → (窗格键, 窗格)`。
    panes: Mutex<HashMap<u32, (u64, Arc<Pane>)>>,
    /// `客户端 ID → 写帧回调`。
    clients: Mutex<Vec<(u64, FrameSink)>>,
    /// `pane_id → 最近的输出字节`（attach 时重放）。
    replay: Mutex<HashMap<u32, Vec<u8>>>,
    /// 差分推屏模式下每个窗格的服务端屏幕（attach 时直接发完整快照）。
    screens: Mutex<HashMap<u32, Arc<Mutex<RemoteScreen>>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn registry() -> &'static Mutex<HashMap<u64, Arc<Session>>> {
    static SESSIONS: OnceLock<Mutex<HashMap<u64, Arc<Session>>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `窗格键 → 会话 ID`：输出泵据此找到当前归属的会话。
fn owners() -> &'static Mutex<HashMap<u64, u64>> {
    static OWNERS: OnceLock<Mutex<HashMap<u64, u64>>> = OnceLock::new();
    OWNERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Session {
    /// 新建会话并登记到全局表。
    pub fn create() -> Arc<Session> {
        let session = Arc::new(Session {
            id: next_id(),
            panes: Mutex::new(HashMap::new()),
            clients: Mutex::new(Vec::new()),
            replay: Mutex::new(HashMap::new()),
            screens: Mutex::new(HashMap::new()),
        });
        lock(registry()).insert(session.id, session.clone());
        session
    }

    pub fn get(id: u64) -> Option<Arc<Session>> {
        lock(registry()).get(&id).cloned()
    }

    /// 这个窗格键的输出回调：按「窗格键 → 会话」路由到当前会话。
    pub fn pane_sink(key: u64) -> FrameSink {
        Arc::new(move |frame: Vec<u8>| {
            let id = lock(owners()).get(&key).copied();
            let Some(id) = id else { return };
            if let Some(session) = Session::get(id) {
                session.route(&frame);
            }
        })
    }

    /// 分配一个窗格键（在 `Pane::spawn` 之前调用）。
    pub fn new_pane_key(&self) -> u64 {
        let key = next_id();
        lock(owners()).insert(key, self.id);
        key
    }

    /// 登记窗格（`key` 由 `new_pane_key` 分配）。
    pub fn add_pane(&self, pane_id: u32, key: u64, pane: Arc<Pane>) {
        lock(&self.panes).insert(pane_id, (key, pane));
        lock(&self.replay).entry(pane_id).or_default();
    }

    pub fn pane(&self, pane_id: u32) -> Option<Arc<Pane>> {
        lock(&self.panes).get(&pane_id).map(|(_, pane)| pane.clone())
    }

    pub fn has_pane(&self, pane_id: u32) -> bool {
        lock(&self.panes).contains_key(&pane_id)
    }

    /// 移除窗格（`ClosePane`）：返回是否真的删掉了。
    pub fn remove_pane(&self, pane_id: u32) -> bool {
        let removed = lock(&self.panes).remove(&pane_id);
        lock(&self.replay).remove(&pane_id);
        lock(&self.screens).remove(&pane_id);
        if let Some((key, _)) = removed {
            lock(owners()).remove(&key);
            true
        } else {
            false
        }
    }

    pub fn pane_count(&self) -> usize {
        lock(&self.panes).len()
    }

    /// 登记差分推屏的屏幕模型（差分模式下由服务端维护）。
    pub fn register_screen(&self, pane_id: u32, screen: Arc<Mutex<RemoteScreen>>) {
        lock(&self.screens).insert(pane_id, screen);
    }

    pub fn screen(&self, pane_id: u32) -> Option<Arc<Mutex<RemoteScreen>>> {
        lock(&self.screens).get(&pane_id).cloned()
    }

    /// 广播一帧给所有已连接客户端（不写重放缓冲）。
    pub fn broadcast(&self, frame: Vec<u8>) {
        let clients: Vec<FrameSink> = lock(&self.clients)
            .iter()
            .map(|(_, sink)| sink.clone())
            .collect();
        for sink in clients {
            sink(frame.clone());
        }
    }

    /// 当前窗格 ID 快照（正常退出时逐个关闭用）。
    pub fn pane_ids_snapshot(&self) -> Vec<u32> {
        lock(&self.panes).keys().copied().collect()
    }

    /// 登记一个客户端（attach 的第一步，先回 Attached 再调 `replay_to`）。
    pub fn register_client(&self, client_id: u64, sink: FrameSink) {
        let mut clients = lock(&self.clients);
        clients.retain(|(id, _)| *id != client_id);
        clients.push((client_id, sink));
    }

    pub fn detach_client(&self, client_id: u64) {
        lock(&self.clients).retain(|(id, _)| *id != client_id);
    }

    pub fn client_count(&self) -> usize {
        lock(&self.clients).len()
    }

    /// 把各窗格的输出缓冲重放给刚接入的客户端。
    pub fn replay_to(&self, client_id: u64) {
        let sink = {
            let clients = lock(&self.clients);
            clients
                .iter()
                .find(|(id, _)| *id == client_id)
                .map(|(_, sink)| sink.clone())
        };
        let Some(sink) = sink else { return };
        // 差分模式：直接发一份完整快照，客户端不用回放字节也不会闪。
        let snapshots: Vec<(u32, Vec<u8>)> = lock(&self.screens)
            .iter()
            .map(|(id, screen)| {
                let mut renderer = screen
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                (*id, renderer.snapshot(*id))
            })
            .collect();
        let covered: Vec<u32> = snapshots.iter().map(|(id, _)| *id).collect();
        for (_, payload) in snapshots {
            sink(proto::encode(FrameType::ScreenDiff, &payload));
        }
        let buffers: Vec<(u32, Vec<u8>)> = lock(&self.replay)
            .iter()
            .filter(|(id, data)| !data.is_empty() && !covered.contains(id))
            .map(|(id, data)| (*id, data.clone()))
            .collect();
        for (pane_id, data) in buffers {
            let payload = msg::PaneData { pane_id, data }.encode();
            sink(proto::encode(FrameType::Output, &payload));
        }
    }

    /// 窗格输出帧：记进重放缓冲，再广播给所有已连接客户端。
    fn route(&self, frame: &[u8]) {
        if frame.len() >= proto::HEADER_LEN {
            if let Ok((ty, len)) = proto::decode_header(&frame[..proto::HEADER_LEN]) {
                if ty == FrameType::Output && frame.len() >= proto::HEADER_LEN + len {
                    if let Ok(data) = msg::PaneData::decode(&frame[proto::HEADER_LEN..]) {
                        self.record(data.pane_id, &data.data);
                    }
                }
            }
        }
        let clients: Vec<FrameSink> = lock(&self.clients)
            .iter()
            .map(|(_, sink)| sink.clone())
            .collect();
        for sink in clients {
            sink(frame.to_vec());
        }
    }

    fn record(&self, pane_id: u32, data: &[u8]) {
        let mut replay = lock(&self.replay);
        let buffer = replay.entry(pane_id).or_default();
        buffer.extend_from_slice(data);
        if buffer.len() > REPLAY_LIMIT {
            let excess = buffer.len() - REPLAY_LIMIT;
            // 尽量从整行边界开始丢弃，避免重放出半截转义序列。
            let cut = buffer[excess..]
                .iter()
                .position(|b| *b == b'\n')
                .map(|offset| excess + offset + 1)
                .unwrap_or(excess);
            buffer.drain(..cut.min(buffer.len()));
        }
    }
}

/// 把 `ids` 从 `from` 搬到新会话；返回新会话（没有任何窗格被搬走时返回 `None`）。
pub fn move_panes(from: &Session, ids: &[u32]) -> Option<Arc<Session>> {
    let target = Session::create();
    let mut moved = 0usize;
    for pane_id in ids {
        let entry = lock(&from.panes).remove(pane_id);
        if let Some((key, pane)) = entry {
            lock(&from.replay).remove(pane_id);
            lock(owners()).insert(key, target.id);
            lock(&target.panes).insert(*pane_id, (key, pane));
            moved += 1;
        }
    }
    if moved == 0 {
        lock(registry()).remove(&target.id);
        return None;
    }
    Some(target)
}

/// 没有任何窗格、也没有客户端的会话从全局表里清掉（服务端定期调用）。
pub fn sweep() {
    let ids: Vec<u64> = lock(registry())
        .iter()
        .filter(|(_, session)| session.pane_count() == 0 && session.client_count() == 0)
        .map(|(id, _)| *id)
        .collect();
    if ids.is_empty() {
        return;
    }
    let mut sessions = lock(registry());
    for id in ids {
        let empty = sessions
            .get(&id)
            .map(|session| session.pane_count() == 0 && session.client_count() == 0)
            .unwrap_or(false);
        if empty {
            sessions.remove(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_buffer_keeps_tail_on_overflow() {
        let session = Session::create();
        // 直接写重放缓冲（不需要真实窗格）。
        session.record(1, b"first\n");
        let chunk = "x".repeat(REPLAY_LIMIT + 1024);
        session.record(1, chunk.as_bytes());
        let replay = lock(&session.replay);
        let buffer = replay.get(&1).expect("缓冲存在");
        assert!(buffer.len() <= REPLAY_LIMIT + 1024);
        assert!(!buffer.is_empty());
        // 溢出后从整行边界丢弃，尾部内容必须保留。
        assert!(buffer.ends_with(b"x"));
        drop(replay);
        lock(registry()).remove(&session.id);
    }

    #[test]
    fn attach_and_detach_track_clients() {
        let session = Session::create();
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let sink: FrameSink = Arc::new(move |frame| {
            let _ = tx.send(frame);
        });
        session.register_client(1, sink.clone());
        assert_eq!(session.client_count(), 1);
        session.record(5, b"hello");
        session.replay_to(1);
        let frame = rx.try_recv().expect("应收到重放帧");
        let (ty, len) = proto::decode_header(&frame[..proto::HEADER_LEN]).unwrap();
        assert_eq!(ty, FrameType::Output);
        let data = msg::PaneData::decode(&frame[proto::HEADER_LEN..len + proto::HEADER_LEN]).unwrap();
        assert_eq!(data.pane_id, 5);
        assert_eq!(data.data, b"hello");
        session.detach_client(1);
        assert_eq!(session.client_count(), 0);
        lock(registry()).remove(&session.id);
    }

    #[test]
    fn move_panes_without_panes_returns_none() {
        let session = Session::create();
        assert!(move_panes(&session, &[9, 10]).is_none());
        lock(registry()).remove(&session.id);
    }

    #[test]
    fn sweep_removes_empty_sessions() {
        let session = Session::create();
        let id = session.id;
        drop(session);
        sweep();
        assert!(Session::get(id).is_none());
    }
}
