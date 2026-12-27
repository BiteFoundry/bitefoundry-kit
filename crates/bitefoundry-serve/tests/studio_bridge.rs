use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, OnceLock, RwLock},
    thread,
    time::{Duration, Instant},
};

use bitefoundry_serve::studio_bridge::{
    fetch_selection, post_goto, GotoRequest, SelectionSnapshot, SharedSelection, StudioBridge,
    StudioClientError,
};
use serde_json::{json, Value};

/// Every test shares one runtime directory and uses its own document path.
fn runtime_dir() -> &'static Path {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("XDG_RUNTIME_DIR", dir.path());
        dir
    })
    .path()
}

fn document(name: &str) -> PathBuf {
    let path = runtime_dir().join(name);
    fs::write(&path, name).unwrap();
    path
}

fn selection(text: &str) -> SharedSelection {
    Arc::new(RwLock::new(SelectionSnapshot {
        app: "xlsx".to_string(),
        file: "book.xlsx".to_string(),
        dirty: false,
        selection: json!({ "kind": "xlsx_range", "text_preview": text }),
    }))
}

fn start(path: &Path, text: &str) -> StudioBridge {
    StudioBridge::start("xlsx", path, selection(text), |request: GotoRequest| {
        request.accept(json!({ "ok": true }));
    })
    .unwrap()
}

fn preview(path: &Path) -> String {
    let snapshot = fetch_selection("xlsx", path).unwrap();
    snapshot.selection["text_preview"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Registrations of `path`, oldest first.
fn registrations(path: &Path) -> Vec<(PathBuf, Value)> {
    let canonical = fs::canonicalize(path).unwrap();
    let mut found: Vec<_> = fs::read_dir(runtime_dir().join("bitefoundry"))
        .unwrap()
        .filter_map(|entry| {
            let path = entry.unwrap().path();
            let json: Value = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
            (json["file_path"] == canonical.to_string_lossy().as_ref()).then_some((path, json))
        })
        .collect();
    found.sort_by_key(|(path, _)| fs::metadata(path).unwrap().modified().unwrap());
    found
}

fn raw_status(port: u64, request: &str, headers: &str) -> u16 {
    let mut stream = TcpStream::connect(("127.0.0.1", port as u16)).unwrap();
    write!(
        stream,
        "{request} HTTP/1.1\r\nConnection: close\r\n{headers}\r\n"
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response.split(' ').nth(1).unwrap().parse().unwrap()
}

#[test]
fn client_reads_live_selection_and_goto_runs_on_the_tui_thread() {
    let path = document("round-trip.xlsx");
    let shared = selection("before");
    let (events, tui) = mpsc::channel::<GotoRequest>();
    let _bridge = StudioBridge::start("xlsx", &path, shared.clone(), move |request| {
        let _ = events.send(request);
    })
    .unwrap();
    let tui = thread::spawn(move || {
        for request in tui {
            match request.payload["address"].as_str() {
                Some("Sheet1!A1") => request.accept(json!({ "ok": true, "active": "Sheet1!A1" })),
                Some("Sheet9!A1") => request.reject("not_found"),
                Some("unanswered") => drop(request),
                Some("quit") => return request.accept(Value::Null),
                _ => request.reject("active_interaction"),
            }
        }
    });

    assert_eq!(preview(&path), "before");
    {
        let mut snapshot = shared.write().unwrap();
        snapshot.dirty = true;
        snapshot.selection["text_preview"] = json!("after 한글");
    }
    let snapshot = fetch_selection("xlsx", &path).unwrap();
    assert_eq!(snapshot, *shared.read().unwrap());

    let goto = |address: &str| post_goto("xlsx", &path, &json!({ "address": address }));
    assert_eq!(goto("Sheet1!A1").unwrap()["active"], "Sheet1!A1");
    for (address, expected_status, reason) in [
        ("Sheet9!A1", 404, "not_found"),
        ("B2", 409, "active_interaction"),
        ("unanswered", 409, "studio_closing"),
    ] {
        match goto(address) {
            Err(StudioClientError::Rejected { status, code, .. }) => {
                assert_eq!((status, code.as_str()), (expected_status, reason));
            }
            other => panic!("{address}: {other:?}"),
        }
    }
    assert_eq!(goto("quit"), Ok(Value::Null));
    tui.join().unwrap();
}

#[test]
fn only_the_two_routes_exist_behind_the_full_security_stack() {
    let path = document("security.xlsx");
    let _bridge = start(&path, "x");
    let registration = registrations(&path).remove(0).1;
    let port = registration["port"].as_u64().unwrap();
    let token = registration["token"].as_str().unwrap();
    assert_eq!(token.len(), 64);
    let host = format!("Host: 127.0.0.1:{port}\r\n");
    let auth = format!("Authorization: Bearer {token}\r\n");
    let ok = format!("{host}{auth}");
    let get = "GET /api/selection";

    assert_eq!(raw_status(port, get, &ok), 200);
    assert_eq!(raw_status(port, get, &host), 401);
    let wrong = format!("{host}Authorization: Bearer nope\r\n");
    assert_eq!(raw_status(port, get, &wrong), 401);
    assert_eq!(raw_status(port, "POST /api/goto", &host), 401);

    let foreign_host = format!("Host: evil.example:{port}\r\n{auth}");
    assert_eq!(raw_status(port, get, &foreign_host), 403);
    for header in ["Origin: https://evil.example", "Sec-Fetch-Site: cross-site"] {
        assert_eq!(raw_status(port, get, &format!("{ok}{header}\r\n")), 403);
    }

    for route in [
        "POST /mcp",
        "GET /mcp",
        "POST /api/edit",
        "POST /api/save",
        "GET /",
        "GET /health",
    ] {
        assert_eq!(raw_status(port, route, &ok), 404, "{route}");
    }
    assert_eq!(raw_status(port, "POST /api/selection", &ok), 405);
    // A browser "simple request" body type is refused even with the token.
    let text = format!("{ok}Content-Type: text/plain\r\n");
    assert_eq!(raw_status(port, "POST /api/goto", &text), 415);
    let not_json = format!("{ok}Content-Type: application/json\r\n");
    assert_eq!(raw_status(port, "POST /api/goto", &not_json), 400);
}

#[test]
fn closing_one_of_two_studios_keeps_the_sibling_reachable() {
    let path = document("siblings.xlsx");
    let first = start(&path, "first");
    thread::sleep(Duration::from_millis(20));
    let second = start(&path, "second");
    assert_eq!(registrations(&path).len(), 2);
    assert_eq!(preview(&path), "second");

    thread::sleep(Duration::from_millis(20));
    first.mark_active();
    assert_eq!(preview(&path), "first");

    drop(first);
    assert_eq!(registrations(&path).len(), 1);
    assert_eq!(preview(&path), "second");

    drop(second);
    assert_eq!(registrations(&path).len(), 0);
    assert!(matches!(
        fetch_selection("xlsx", &path),
        Err(StudioClientError::NoActiveStudio { .. })
    ));
}

#[test]
fn rotating_replaces_token_registration_and_server() {
    let (old, new) = (document("old.xlsx"), document("new.xlsx"));
    let bridge = start(&old, "old");
    let before = registrations(&old).remove(0).1;

    let bridge = bridge.rotate(&new, selection("new")).unwrap();
    assert!(registrations(&old).is_empty());
    let after = registrations(&new).remove(0).1;
    assert_ne!(before["token"], after["token"]);
    assert_ne!(before["instance_id"], after["instance_id"]);
    assert!(matches!(
        fetch_selection("xlsx", &old),
        Err(StudioClientError::NoActiveStudio { .. })
    ));
    assert_eq!(preview(&new), "new");
    assert_eq!(
        post_goto("xlsx", &new, &json!({})),
        Ok(json!({ "ok": true }))
    );

    let port = after["port"].as_u64().unwrap();
    let old_token = format!(
        "Host: 127.0.0.1\r\nAuthorization: Bearer {}\r\n",
        before["token"].as_str().unwrap()
    );
    assert_eq!(raw_status(port, "GET /api/selection", &old_token), 401);
    drop(bridge);
}

#[test]
fn other_apps_and_files_do_not_match() {
    let path = document("match.xlsx");
    let _bridge = start(&path, "x");
    for (app, file) in [("docx", path), ("xlsx", document("other.xlsx"))] {
        let err = fetch_selection(app, &file).unwrap_err();
        assert!(err.to_string().starts_with("no_active_studio"), "{err}");
    }
}

#[test]
fn drop_is_quick_with_a_stalled_client_and_an_unanswered_goto() {
    let path = document("stalled.xlsx");
    let (events, tui) = mpsc::channel::<GotoRequest>();
    let bridge = StudioBridge::start("xlsx", &path, selection("x"), move |request| {
        let _ = events.send(request);
    })
    .unwrap();
    let port = registrations(&path)[0].1["port"].as_u64().unwrap();
    let mut stalled = TcpStream::connect(("127.0.0.1", port as u16)).unwrap();
    stalled.write_all(b"GET /api/sel").unwrap();
    let client = thread::spawn({
        let path = path.clone();
        move || post_goto("xlsx", &path, &json!({}))
    });
    let _unanswered = tui.recv_timeout(Duration::from_secs(5)).unwrap();

    let started = Instant::now();
    drop(bridge);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(matches!(
        client.join().unwrap(),
        Err(StudioClientError::NoActiveStudio { .. })
    ));
}

#[test]
fn queued_goto_expires_when_the_bridge_rotates() {
    let (old, new) = (document("goto-old.xlsx"), document("goto-new.xlsx"));
    let (events, tui) = mpsc::channel::<GotoRequest>();
    let bridge = StudioBridge::start("xlsx", &old, selection("old"), move |request| {
        let _ = events.send(request);
    })
    .unwrap();
    let send_goto = |path: &Path| {
        let path = path.to_path_buf();
        thread::spawn(move || post_goto("xlsx", &path, &json!({})))
    };
    let old_client = send_goto(&old);
    let queued = tui.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(queued.is_active());

    let _bridge = bridge.rotate(&new, selection("new")).unwrap();
    assert!(!queued.is_active());
    queued.accept(json!({ "ok": true }));
    assert!(old_client.join().unwrap().is_err());

    let new_client = send_goto(&new);
    let request = tui.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(request.is_active());
    request.accept(json!({ "ok": true }));
    assert_eq!(new_client.join().unwrap(), Ok(json!({ "ok": true })));
}

#[test]
fn queued_goto_expires_when_the_client_was_told_studio_busy() {
    let path = document("goto-timeout.xlsx");
    let (events, tui) = mpsc::channel::<GotoRequest>();
    let _bridge = StudioBridge::start("xlsx", &path, selection("x"), move |request| {
        let _ = events.send(request);
    })
    .unwrap();
    let error = post_goto("xlsx", &path, &json!({})).unwrap_err();
    assert!(error.to_string().starts_with("studio_busy"), "{error}");
    let queued = tui.try_recv().unwrap();
    assert!(!queued.is_active());
    queued.reject("dirty");
}

#[test]
fn closing_does_not_wait_for_a_selection_lock_held_by_the_caller() {
    let (old, new) = (document("lock-old.xlsx"), document("lock-new.xlsx"));
    let shared = selection("x");
    let start = || StudioBridge::start("xlsx", &old, shared.clone(), |_| {}).unwrap();
    let rotate: fn(StudioBridge, &Path) = |bridge, new| {
        bridge.rotate(new, selection("new")).unwrap();
    };
    let close: fn(StudioBridge, &Path) = |bridge, _| drop(bridge);

    for stop in [rotate, close] {
        let bridge = start();
        let registration = registrations(&old).remove(0).1;
        let port = registration["port"].as_u64().unwrap() as u16;
        let _writing = shared.write().unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(
            client,
            "GET /api/selection HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
             Authorization: Bearer {}\r\n\r\n",
            registration["token"].as_str().unwrap()
        )
        .unwrap();
        thread::sleep(Duration::from_millis(100));

        // On another thread, so that a deadlock fails the test instead of hanging it.
        let (done, finished) = mpsc::channel();
        let new = new.clone();
        thread::spawn(move || {
            stop(bridge, &new);
            let _ = done.send(());
        });
        finished
            .recv_timeout(Duration::from_millis(200))
            .expect("closing must not wait for the selection lock");
    }
}

#[test]
fn selection_larger_than_64_mib_is_read_completely() {
    let path = document("large.xlsx");
    let text = "x".repeat(64 * 1024 * 1024 + 1);
    let _bridge = start(&path, &text);
    assert!(preview(&path) == text);
}
