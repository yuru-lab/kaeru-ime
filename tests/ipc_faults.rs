//! Authored synthetic protocol peers. No model, user profile, network, or OS
//! settings are involved. Every stalled peer has a finite self-expiry.
#![cfg(unix)]
use kaeru_ime::{
    ipc::{LocalProcess, MAX_MODEL_FRAME, REQUEST},
    resident::MozcWorker,
    InputKind, Request,
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Peer {
    dir: PathBuf,
    executable: PathBuf,
}
impl Peer {
    fn new(body: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "ime-ipc-synthetic-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let executable = dir.join("peer.py");
        let prelude = "#!/usr/bin/env python3\nimport os, struct, sys, time\ndef reply(ident=0, text=b'ready', status=0):\n    data=struct.pack('<BBHQIQ',1,128,0,ident,status,0)+text\n    os.write(1,struct.pack('<I',len(data))+data)\ndef read_request():\n    n=struct.unpack('<I',sys.stdin.buffer.read(4))[0]\n    return sys.stdin.buffer.read(n)\n";
        fs::write(&executable, format!("{prelude}\n{body}\n")).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        Self { dir, executable }
    }
    fn spawn(&self) -> LocalProcess {
        LocalProcess::spawn(
            &self.executable,
            &[],
            MAX_MODEL_FRAME,
            Duration::from_secs(2),
        )
        .expect("synthetic peer must become ready")
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}
fn bounded(start: Instant) {
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "IPC deadline/cleanup exceeded bounded allowance"
    );
}

#[test]
fn startup_stall_is_bounded() {
    let peer = Peer::new("time.sleep(3)");
    let start = Instant::now();
    assert!(LocalProcess::spawn(
        &peer.executable,
        &[],
        MAX_MODEL_FRAME,
        Duration::from_millis(50)
    )
    .is_err());
    bounded(start);
}
#[test]
fn partial_startup_frame_is_bounded() {
    let peer = Peer::new("os.write(1,struct.pack('<I',100)+b'\\x01'); time.sleep(3)");
    let start = Instant::now();
    assert!(LocalProcess::spawn(
        &peer.executable,
        &[],
        MAX_MODEL_FRAME,
        Duration::from_millis(50)
    )
    .is_err());
    bounded(start);
}
#[test]
fn incorrect_ready_identity_is_rejected() {
    let peer = Peer::new("reply(99); time.sleep(3)");
    let start = Instant::now();
    assert!(LocalProcess::spawn(
        &peer.executable,
        &[],
        MAX_MODEL_FRAME,
        Duration::from_secs(1)
    )
    .is_err());
    bounded(start);
}
#[test]
fn read_stall_and_drop_are_bounded() {
    let peer = Peer::new(
        "reply(); read_request(); os.write(1,struct.pack('<I',100)+b'\\x01'); time.sleep(3)",
    );
    let mut process = peer.spawn();
    process
        .send(REQUEST, 1, b"synthetic".to_vec(), Duration::from_millis(50))
        .unwrap();
    let start = Instant::now();
    assert!(process
        .receive(Duration::from_millis(50))
        .unwrap()
        .is_none());
    drop(process);
    bounded(start);
}
#[test]
fn full_input_pipe_write_stall_is_bounded_and_poisoned() {
    let peer = Peer::new("reply(); time.sleep(3)");
    let mut process = peer.spawn();
    let start = Instant::now();
    assert!(process
        .send(
            REQUEST,
            1,
            vec![b'x'; MAX_MODEL_FRAME - 12],
            Duration::from_millis(50)
        )
        .is_err());
    assert!(process
        .send(REQUEST, 2, vec![], Duration::from_millis(50))
        .is_err());
    drop(process);
    bounded(start);
}
#[test]
fn malformed_and_truncated_responses_fail_closed() {
    for body in [
        "reply(); read_request(); os.write(1,struct.pack('<I',0xffffffff)); time.sleep(3)",
        "reply(); read_request(); os.write(1,struct.pack('<I',12)+b'\\x01'); sys.exit(0)",
        "reply(); read_request(); reply(1,b'',6); time.sleep(3)",
        "reply(); read_request(); reply(1,b'\\xff'); time.sleep(3)",
    ] {
        let peer = Peer::new(body);
        let mut process = peer.spawn();
        process
            .send(REQUEST, 1, vec![], Duration::from_millis(50))
            .unwrap();
        let start = Instant::now();
        assert!(process.receive(Duration::from_secs(1)).is_err());
        drop(process);
        bounded(start);
    }
}
#[test]
fn mozc_wrapper_rejects_wrong_response_id_and_discards_child() {
    let peer = Peer::new("reply(); read_request(); reply(999,b'{}'); time.sleep(3)");
    let data = peer.dir.join("synthetic-data");
    fs::write(&data, []).unwrap();
    let mut worker = MozcWorker::new(&peer.executable, &data, &peer.dir.join("profiles")).unwrap();
    let req = Request {
        reading: "はし".into(),
        context: String::new(),
        kind: InputKind::Normal,
        private: false,
    };
    let start = Instant::now();
    let result = worker.convert(1, &req, 8, Duration::from_secs(1));
    assert_eq!(result.unwrap_err(), "native response ID mismatch");
    assert_eq!(worker.requests_sent, 1);
    assert!(worker.pid().is_none());
    bounded(start);
}

#[test]
fn inherited_stdout_descendant_does_not_block_drop() {
    // A finite-lived descendant deliberately retains stdout. The test records
    // only its own child's PID and terminates it even if an assertion fails.
    let peer = Peer::new("pid=os.fork()\nif pid==0:\n    os.close(0)\n    time.sleep(3)\n    os._exit(0)\nwith open(os.path.join(os.path.dirname(__file__),'descendant.pid'),'w') as f: f.write(str(pid))\nreply()\ntime.sleep(3)");
    struct Descendant(i32);
    impl Drop for Descendant {
        fn drop(&mut self) {
            // This PID was obtained only from our just-created synthetic peer.
            unsafe {
                libc::kill(self.0, libc::SIGKILL);
            }
        }
    }
    let process = peer.spawn();
    let _descendant = Descendant(
        fs::read_to_string(peer.dir.join("descendant.pid"))
            .unwrap()
            .parse()
            .unwrap(),
    );
    let start = Instant::now();
    drop(process);
    bounded(start);
}

fn restart_stalling_peer() -> Peer {
    Peer::new("marker=os.path.join(os.path.dirname(__file__),'started')\nif os.path.exists(marker): time.sleep(3)\nopen(marker,'w').close()\nreply()\nread_request()\nreply(999,b'{}')\ntime.sleep(3)")
}

#[test]
fn mozc_restart_readiness_respects_remaining_request_budget() {
    let peer = restart_stalling_peer();
    let data = peer.dir.join("synthetic-data");
    fs::write(&data, []).unwrap();
    let mut worker = MozcWorker::new(&peer.executable, &data, &peer.dir.join("profiles")).unwrap();
    let req = Request {
        reading: "はし".into(),
        context: String::new(),
        kind: InputKind::Normal,
        private: false,
    };
    assert!(worker.convert(1, &req, 8, Duration::from_secs(1)).is_err());
    assert!(worker.pid().is_none());
    let start = Instant::now();
    assert!(worker
        .convert(2, &req, 8, Duration::from_millis(50))
        .is_err());
    bounded(start);
    assert_eq!(
        worker.requests_sent, 1,
        "restart timeout must not send input"
    );
}

#[test]
fn model_restart_readiness_respects_remaining_request_budget() {
    use kaeru_ime::{model::Reranker, resident::ResidentZenz, Candidate};
    let peer = restart_stalling_peer();
    let data = peer.dir.join("synthetic-model");
    fs::write(&data, []).unwrap();
    let mut worker = ResidentZenz::new(&peer.executable, &data, true).unwrap();
    let req = Request {
        reading: "はし".into(),
        context: String::new(),
        kind: InputKind::Normal,
        private: false,
    };
    let candidates = vec![Candidate {
        text: "橋".into(),
        source: "external_ime".into(),
    }];
    assert!(worker
        .rank(&req, &candidates, Duration::from_secs(1))
        .is_err());
    assert_eq!(worker.stats.snapshot().pid, 0);
    let start = Instant::now();
    assert!(worker
        .rank(&req, &candidates, Duration::from_millis(50))
        .is_err());
    bounded(start);
    assert_eq!(
        worker.stats.snapshot().requests,
        1,
        "restart timeout must not send input"
    );
}
