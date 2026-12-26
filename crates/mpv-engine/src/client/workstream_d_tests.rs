use super::*;
use crate::config::MpvStartupConfig;

#[test]
fn screenshot_filename_matches_electron_datetime_format() {
    assert_eq!(
        format_screenshot_filename(
            ScreenshotTimestamp {
                year: 2026,
                month: 12,
                day: 16,
                hour: 9,
                minute: 5,
                second: 7,
                millis: 42,
            },
            0x00ab_cdef,
            ScreenshotFormat::Png
        ),
        "hybrid-player-2026-12-16-09-05-07-042-abcdef.png"
    );
    assert_eq!(
        format_screenshot_filename(
            ScreenshotTimestamp {
                year: 2025,
                month: 1,
                day: 2,
                hour: 3,
                minute: 4,
                second: 5,
                millis: 6,
            },
            0x1234,
            ScreenshotFormat::Jpg
        ),
        "hybrid-player-2025-01-02-03-04-05-006-001234.jpg"
    );
}

#[test]
fn subprocess_args_and_ipc_line_parsing_work() {
    let cfg = MpvStartupConfig::default();
    let input_conf = Path::new(r"C:\Temp\hybrid player input\input.conf");
    let wid_args = cfg.build_subprocess_args_with_input_conf(
        r"\\.\pipe\hybrid-test-ipc",
        Some(0x1234),
        Some(input_conf),
    );
    assert!(wid_args.contains(&"--input-ipc-server=\\\\.\\pipe\\hybrid-test-ipc".to_string()));
    assert_eq!(
        wid_args
            .iter()
            .filter(|arg| arg.starts_with("--input-conf="))
            .collect::<Vec<_>>(),
        vec![&format!("--input-conf={}", input_conf.display())]
    );
    assert!(wid_args.contains(&"--no-config".to_string()));
    assert!(wid_args.contains(&"--vo=gpu".to_string()));
    assert!(wid_args.contains(&"--hwdec=d3d11va".to_string()));
    // Electron oracle does not pass extra scaling/tone-mapping/dithering options.
    for opt in [
        "--scale=",
        "--dscale=",
        "--cscale=",
        "--tone-mapping=",
        "--hdr-compute-peak=",
        "--gamut-mapping-mode=",
        "--dither-depth=",
        "--dither=",
    ] {
        assert!(
            !wid_args.iter().any(|a| a.starts_with(opt)),
            "unexpected oracle-divergent option {opt}"
        );
    }
    assert!(wid_args.contains(&"--wid=4660".to_string()));

    let null_args = cfg.build_subprocess_args_with_input_conf(
        r"\\.\pipe\hybrid-test-ipc",
        None,
        Some(input_conf),
    );
    assert!(null_args.contains(&"--vo=null".to_string()));
    assert!(null_args.contains(&"--force-window=no".to_string()));
    assert!(null_args.contains(&format!("--input-conf={}", input_conf.display())));

    let libmpv_opts = cfg.build_option_pairs_with_input_conf(Some(input_conf));
    assert_eq!(
        libmpv_opts
            .iter()
            .find(|(name, _)| name == "input-conf")
            .map(|(_, value)| value.as_str()),
        Some(input_conf.to_string_lossy().as_ref())
    );

    match parse_subprocess_ipc_line(r#"{"request_id":7,"error":"success","data":42}"#) {
        Some(ParsedIpcLine::Reply {
            request_id: 7,
            result: Ok(v),
        }) => {
            assert_eq!(v, serde_json::json!(42));
        }
        other => panic!("unexpected parsed reply: {other:?}"),
    }

    match parse_subprocess_ipc_line(r#"{"request_id":9,"error":"property unavailable"}"#) {
        Some(ParsedIpcLine::Reply {
            request_id: 9,
            result: Err(e),
        }) => {
            assert_eq!(e, "property unavailable");
        }
        other => panic!("unexpected error reply: {other:?}"),
    }

    match parse_subprocess_ipc_line(
        r#"{"event":"client-message","args":["hybrid-toggle-fullscreen"]}"#,
    ) {
        Some(ParsedIpcLine::Event(MpvEvent::ClientMessage { args })) => {
            assert_eq!(args, vec!["hybrid-toggle-fullscreen"]);
        }
        other => panic!("unexpected client-message event: {other:?}"),
    }

    match parse_subprocess_ipc_line(
        r#"{"event":"end-file","reason":"error","file_error":"loading failed","playlist_entry_id":42}"#,
    ) {
        Some(ParsedIpcLine::Event(MpvEvent::EndFile {
            reason: EndFileReason::Error,
            error,
            playlist_entry_id,
        })) => {
            assert_eq!(error.as_deref(), Some("loading failed"));
            assert_eq!(playlist_entry_id, 42);
        }
        other => panic!("unexpected end-file event: {other:?}"),
    }

    match parse_subprocess_ipc_line(r#"{"event":"start-file","playlist_entry_id":42}"#) {
        Some(ParsedIpcLine::Event(MpvEvent::StartFile { playlist_entry_id })) => {
            assert_eq!(playlist_entry_id, 42);
        }
        other => panic!("unexpected start-file event: {other:?}"),
    }
}

#[test]
fn concurrent_load_file_at_serializes_start_and_loadfile() {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    let pipe_name = format!(
        r"\\.\pipe\hybrid-mpv-load-serial-test-{}",
        std::process::id()
    );
    let wide: Vec<u16> = OsStr::new(&pipe_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let server_raw = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            1,
            4096,
            4096,
            0,
            std::ptr::null(),
        )
    };
    assert_ne!(server_raw, INVALID_HANDLE_VALUE, "CreateNamedPipeW failed");
    let mut server_file = unsafe { fs::File::from_raw_handle(server_raw as _) };

    let recorded_cmds = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded_server = Arc::clone(&recorded_cmds);
    let server_thread = thread::spawn(move || {
        unsafe {
            let _ = ConnectNamedPipe(server_file.as_raw_handle() as _, std::ptr::null_mut());
        }
        let mut reader = server_file.try_clone().unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 512];
        loop {
            match reader.read(&mut tmp) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                        let line: Vec<u8> = buf.drain(..=pos).collect();
                        let v: Value = serde_json::from_slice(&line).unwrap();
                        let req_id = v["request_id"].as_u64().unwrap();
                        let cmd = v["command"].as_array().unwrap();
                        let op = cmd[0].as_str().unwrap().to_string();
                        let arg1 = cmd.get(1).and_then(|x| x.as_str()).unwrap_or("");
                        let arg2 = cmd.get(2).and_then(|x| x.as_str()).unwrap_or("");
                        let entry = format!("{op}:{arg1}:{arg2}");
                        lock_unpoisoned(&recorded_server).push(entry);
                        if op == "loadfile" {
                            thread::sleep(Duration::from_millis(45));
                            let reply = format!(
                                "{{\"request_id\":{req_id},\"error\":\"success\",\"data\":{{\"playlist_entry_id\":1}}}}\n"
                            );
                            let _ = server_file.write_all(reply.as_bytes());
                        } else {
                            let reply = format!(
                                "{{\"request_id\":{req_id},\"error\":\"success\",\"data\":null}}\n"
                            );
                            let _ = server_file.write_all(reply.as_bytes());
                        }
                        let _ = server_file.flush();
                    }
                }
            }
        }
    });

    let client_file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&pipe_name)
        .expect("open test named pipe");
    let mut pipe_reader = client_file.try_clone().unwrap();
    let (events_tx, _) = broadcast::channel(64);
    let sub_inner = Arc::new(SubprocessIpcInner {
        child: Mutex::new(None),
        job: Mutex::new(None),
        pipe_writer: Mutex::new(Some(client_file)),
        events_tx,
        pending_sync: Mutex::new(HashMap::new()),
        pending_async: Mutex::new(HashMap::new()),
        next_request_id: AtomicU64::new(1),
        stopping: AtomicBool::new(false),
    });
    let thread_sub = Arc::clone(&sub_inner);
    let ev_thread = thread::spawn(move || {
        MpvClient::run_subprocess_ipc_loop(thread_sub, &mut pipe_reader);
    });
    let client = MpvClient {
        backend: MpvClientBackend::Subprocess(Arc::clone(&sub_inner)),
        event_thread: Mutex::new(Some(ev_thread)),
        load_mutex: tokio::sync::Mutex::new(()),
        current_file: Mutex::new(None),
        screenshot_dir: Mutex::new(PathBuf::from(".")),
        default_screenshot_dir: PathBuf::from("."),
        screenshot_format: Mutex::new(ScreenshotFormat::Jpg),
        auto_organize_screenshots: AtomicBool::new(false),
        burst_sessions: Mutex::new(HashMap::new()),
        _input_conf: None,
        user_agent: String::new(),
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (r1, r2) = tokio::join!(
            client.load_file_at("first.mp4", Some(12.5)),
            client.load_file_at("second.mp4", Some(34.5)),
        );
        assert!(r1.is_ok() && r2.is_ok());
    });

    drop(client);
    let _ = server_thread.join();

    let mut cmds = lock_unpoisoned(&recorded_cmds).clone();
    cmds.retain(|c| !c.starts_with("quit:"));
    assert_eq!(
        cmds.len(),
        4,
        "expected 2 pairs of set_property + loadfile: {cmds:?}"
    );
    let pair1_ok = cmds
        == vec![
            "set_property:options/start:12.500",
            "loadfile:first.mp4:replace",
            "set_property:options/start:34.500",
            "loadfile:second.mp4:replace",
        ];
    let pair2_ok = cmds
        == vec![
            "set_property:options/start:34.500",
            "loadfile:second.mp4:replace",
            "set_property:options/start:12.500",
            "loadfile:first.mp4:replace",
        ];
    assert!(
        pair1_ok || pair2_ok,
        "load_file_at interleaved options/start and loadfile: {cmds:?}"
    );
}
