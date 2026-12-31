import pathlib
p = pathlib.Path("crates/nine-tools/src/browser_tools.rs")
s = p.read_text(encoding="utf-8")

old = """struct BrowserSession {
    child: Child,
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
    user_data_dir: PathBuf,
    port: u16,
}"""
new = """struct BrowserSession {
    child: Child,
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
    user_data_dir: PathBuf,
    port: u16,
    /// W3: kill-on-close Job Object. Held for the session lifetime so the
    /// OS reaps the Chromium tree even on abnormal parent exit. Dropping
    /// the session closes the job handle (after `close()` reaps explicitly).
    _job: Option<crate::proc_tree::JobGuard>,
}"""
assert old in s
s = s.replace(old, new, 1)

old2 = """        let mut sess = BrowserSession {
            child,
            ws,
            next_id: 0,
            user_data_dir: profile_dir,
            port,
        };"""
new2 = """        // W3: assign the browser to a kill-on-close Job Object before
        // connecting, so the OS reaps the Chromium tree on abnormal exit.
        let job = child.id().and_then(crate::proc_tree::JobGuard::assign);
        if job.is_none() {
            tracing::warn!("browser launch: Job Object assignment failed; falling back to explicit taskkill reaping");
        }
        let mut sess = BrowserSession {
            child,
            ws,
            next_id: 0,
            user_data_dir: profile_dir,
            port,
            _job: job,
        };"""
assert old2 in s
s = s.replace(old2, new2, 1)
p.write_text(s, encoding="utf-8", newline="")
print("patched browser_tools.rs")
