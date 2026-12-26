use super::*;

#[derive(Debug, Clone)]
pub enum EndFileReason {
    Eof,
    Stop,
    Quit,
    Error,
    Redirect,
    Unknown(i32),
}

impl EndFileReason {
    fn from_raw(raw: i32) -> Self {
        match raw {
            MPV_END_FILE_REASON_EOF => Self::Eof,
            MPV_END_FILE_REASON_STOP => Self::Stop,
            MPV_END_FILE_REASON_QUIT => Self::Quit,
            MPV_END_FILE_REASON_ERROR => Self::Error,
            MPV_END_FILE_REASON_REDIRECT => Self::Redirect,
            other => Self::Unknown(other),
        }
    }
}

#[derive(Debug, Clone)]
pub enum MpvEvent {
    PropertyChange {
        name: String,
        value: Value,
        userdata: u64,
    },
    StartFile {
        playlist_entry_id: i64,
    },
    FileLoaded,
    EndFile {
        reason: EndFileReason,
        error: Option<String>,
        playlist_entry_id: i64,
    },
    Seek,
    PlaybackRestart,
    VideoReconfig,
    ClientMessage {
        args: Vec<String>,
    },
    LogMessage {
        prefix: String,
        level: String,
        text: String,
    },
    Shutdown,
}

#[derive(Debug)]
pub enum ParsedIpcLine {
    Reply {
        request_id: u64,
        result: std::result::Result<Value, String>,
    },
    Event(MpvEvent),
}

/// Parses one newline-delimited JSON IPC message emitted by `mpv --input-ipc-server`.
pub fn parse_subprocess_ipc_line(line: &str) -> Option<ParsedIpcLine> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(trimmed).ok()?;
    if let Some(req_id) = v.get("request_id").and_then(|r| r.as_u64()) {
        let err = v.get("error").and_then(|e| e.as_str()).unwrap_or("success");
        let result = if err == "success" {
            Ok(v.get("data").cloned().unwrap_or(Value::Null))
        } else {
            Err(err.to_owned())
        };
        return Some(ParsedIpcLine::Reply {
            request_id: req_id,
            result,
        });
    }

    let ev_name = v.get("event").and_then(|e| e.as_str())?;
    let ev = match ev_name {
        "start-file" => {
            let playlist_entry_id = v
                .get("playlist_entry_id")
                .and_then(|x| x.as_i64())
                .unwrap_or(0);
            MpvEvent::StartFile { playlist_entry_id }
        }
        "file-loaded" => MpvEvent::FileLoaded,
        "playback-restart" => MpvEvent::PlaybackRestart,
        "seek" => MpvEvent::Seek,
        "video-reconfig" => MpvEvent::VideoReconfig,
        "shutdown" => MpvEvent::Shutdown,
        "end-file" => {
            let reason_str = v.get("reason").and_then(|r| r.as_str()).unwrap_or("eof");
            let reason = match reason_str {
                "eof" => EndFileReason::Eof,
                "stop" => EndFileReason::Stop,
                "quit" => EndFileReason::Quit,
                "error" => EndFileReason::Error,
                "redirect" => EndFileReason::Redirect,
                _ => EndFileReason::Unknown(-1),
            };
            let error = v
                .get("file_error")
                .or_else(|| v.get("error"))
                .and_then(|e| e.as_str())
                .map(|s| s.to_owned());
            let playlist_entry_id = v
                .get("playlist_entry_id")
                .and_then(|x| x.as_i64())
                .unwrap_or(0);
            MpvEvent::EndFile {
                reason,
                error,
                playlist_entry_id,
            }
        }
        "property-change" => {
            let name = v
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or_default()
                .to_owned();
            let value = v.get("data").cloned().unwrap_or(Value::Null);
            let userdata = v.get("id").and_then(|i| i.as_u64()).unwrap_or(0);
            MpvEvent::PropertyChange {
                name,
                value,
                userdata,
            }
        }
        "client-message" => {
            let args = v
                .get("args")
                .and_then(|a| a.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(ToOwned::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            MpvEvent::ClientMessage { args }
        }
        "log-message" => MpvEvent::LogMessage {
            prefix: v
                .get("prefix")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_owned(),
            level: v
                .get("level")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_owned(),
            text: v
                .get("text")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_owned(),
        },
        _ => return None,
    };
    Some(ParsedIpcLine::Event(ev))
}

impl MpvClient {
    pub(super) fn run_subprocess_ipc_loop(inner: Arc<SubprocessIpcInner>, reader: &mut fs::File) {
        let mut buf = Vec::with_capacity(4096);
        let mut chunk = [0u8; 4096];
        let raw_handle = HANDLE(reader.as_raw_handle() as *mut c_void);
        let mut sent_shutdown = false;

        let mut idle_sleep_ms = 2u64;
        while !inner.stopping.load(Ordering::Acquire) {
            let mut avail = 0u32;
            let peek_ok =
                unsafe { PeekNamedPipe(raw_handle, None, 0, None, Some(&mut avail), None) };
            if peek_ok.is_err() {
                break;
            }
            if avail == 0 {
                thread::sleep(Duration::from_millis(idle_sleep_ms));
                idle_sleep_ms = (idle_sleep_ms * 2).min(20);
                continue;
            }
            idle_sleep_ms = 2;
            let to_read = (avail as usize).min(chunk.len());
            match reader.read(&mut chunk[..to_read]) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                        let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
                        let line = String::from_utf8_lossy(&line_bytes);
                        if let Some(parsed) = parse_subprocess_ipc_line(&line) {
                            match parsed {
                                ParsedIpcLine::Reply { request_id, result } => {
                                    let mapped = result.map_err(|msg| MpvError::Api {
                                        code: -1,
                                        message: msg,
                                    });
                                    if let Some(tx) =
                                        lock_unpoisoned(&inner.pending_sync).remove(&request_id)
                                    {
                                        let _ = tx.send(mapped);
                                    } else if let Some(tx) =
                                        lock_unpoisoned(&inner.pending_async).remove(&request_id)
                                    {
                                        let _ = tx.send(mapped);
                                    }
                                }
                                ParsedIpcLine::Event(ev) => {
                                    let is_shutdown = matches!(ev, MpvEvent::Shutdown);
                                    let _ = inner.events_tx.send(ev);
                                    if is_shutdown {
                                        sent_shutdown = true;
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
                Err(_) => break,
            }
        }

        // The reader loop is the only consumer of the IPC pipe. Whether it stopped
        // because mpv exited, the pipe broke, or a shutdown event arrived, fail all
        // outstanding requests and notify subscribers instead of leaving them to hit
        // their timeouts (or waiting forever for a `Closed` signal the broadcast
        // sender cannot deliver while the client holds it).
        inner.stopping.store(true, Ordering::Release);
        let mut pending_sync = lock_unpoisoned(&inner.pending_sync);
        for (_, tx) in pending_sync.drain() {
            let _ = tx.send(Err(MpvError::Api {
                code: -1,
                message: "mpv IPC connection closed".to_string(),
            }));
        }
        drop(pending_sync);
        let mut pending_async = lock_unpoisoned(&inner.pending_async);
        for (_, tx) in pending_async.drain() {
            let _ = tx.send(Err(MpvError::Api {
                code: -1,
                message: "mpv IPC connection closed".to_string(),
            }));
        }
        drop(pending_async);
        if !sent_shutdown {
            let _ = inner.events_tx.send(MpvEvent::Shutdown);
        }
    }

    pub(super) fn run_event_loop(inner: Arc<MpvClientInner>, handle_wrap: HandlePtr) {
        let handle = handle_wrap.0;
        let _ = &handle_wrap;
        loop {
            // Drain all queued events with timeout=0 before sleeping.
            loop {
                if inner.destroyed.load(Ordering::Acquire) {
                    return;
                }
                let ev_ptr = unsafe { (inner.api.wait_event)(handle, 0.0) };
                if ev_ptr.is_null() {
                    break;
                }
                let ev = unsafe { &*ev_ptr };
                if ev.event_id == MPV_EVENT_NONE {
                    break;
                }
                Self::dispatch_event(&inner, ev);
                if ev.event_id == MPV_EVENT_SHUTDOWN {
                    return;
                }
            }

            if inner.signal.stopping.load(Ordering::Acquire)
                || inner.destroyed.load(Ordering::Acquire)
            {
                return;
            }

            let res = unsafe { WaitForSingleObject(inner.signal.handle(), INFINITE) };
            if res != WAIT_OBJECT_0 {
                return;
            }
            if inner.signal.stopping.load(Ordering::Acquire)
                || inner.destroyed.load(Ordering::Acquire)
            {
                return;
            }
        }
    }

    fn dispatch_event(inner: &MpvClientInner, ev: &crate::ffi::mpv_event) {
        match ev.event_id {
            MPV_EVENT_COMMAND_REPLY => {
                let result = if ev.error < 0 {
                    Err(MpvError::Api {
                        code: ev.error,
                        message: inner.api.error_message(ev.error),
                    })
                } else if !ev.data.is_null() {
                    let cmd = unsafe { &*(ev.data as *const mpv_event_command) };
                    Ok(unsafe { mpv_node_to_json(&cmd.result) })
                } else {
                    Ok(Value::Null)
                };
                let tx = lock_unpoisoned(&inner.pending_replies).remove(&ev.reply_userdata);
                if let Some(tx) = tx {
                    let _ = tx.send(result);
                }
            }
            MPV_EVENT_GET_PROPERTY_REPLY => {
                let result = if ev.error < 0 {
                    Err(MpvError::Api {
                        code: ev.error,
                        message: inner.api.error_message(ev.error),
                    })
                } else if !ev.data.is_null() {
                    let prop = unsafe { &*(ev.data as *const mpv_event_property) };
                    if prop.format == MPV_FORMAT_NODE && !prop.data.is_null() {
                        Ok(unsafe { mpv_node_to_json(&*(prop.data as *const mpv_node)) })
                    } else {
                        Ok(Value::Null)
                    }
                } else {
                    Ok(Value::Null)
                };
                let tx = lock_unpoisoned(&inner.pending_replies).remove(&ev.reply_userdata);
                if let Some(tx) = tx {
                    let _ = tx.send(result);
                }
            }
            MPV_EVENT_SET_PROPERTY_REPLY => {
                let result = if ev.error < 0 {
                    Err(MpvError::Api {
                        code: ev.error,
                        message: inner.api.error_message(ev.error),
                    })
                } else {
                    Ok(Value::Bool(true))
                };
                let tx = lock_unpoisoned(&inner.pending_replies).remove(&ev.reply_userdata);
                if let Some(tx) = tx {
                    let _ = tx.send(result);
                }
            }
            MPV_EVENT_PROPERTY_CHANGE => {
                if !ev.data.is_null() {
                    let prop = unsafe { &*(ev.data as *const mpv_event_property) };
                    let name = if prop.name.is_null() {
                        String::new()
                    } else {
                        unsafe { CStr::from_ptr(prop.name) }
                            .to_string_lossy()
                            .into_owned()
                    };
                    let value = if prop.format == MPV_FORMAT_NODE && !prop.data.is_null() {
                        unsafe { mpv_node_to_json(&*(prop.data as *const mpv_node)) }
                    } else if prop.format == MPV_FORMAT_STRING && !prop.data.is_null() {
                        let str_ptr = unsafe { *(prop.data as *const *const std::os::raw::c_char) };
                        if str_ptr.is_null() {
                            Value::Null
                        } else {
                            Value::String(
                                unsafe { CStr::from_ptr(str_ptr) }
                                    .to_string_lossy()
                                    .into_owned(),
                            )
                        }
                    } else if prop.format == MPV_FORMAT_FLAG && !prop.data.is_null() {
                        let v = unsafe { *(prop.data as *const i32) };
                        Value::Bool(v != 0)
                    } else {
                        Value::Null
                    };

                    let _ = inner.events_tx.send(MpvEvent::PropertyChange {
                        name,
                        value,
                        userdata: ev.reply_userdata,
                    });
                }
            }
            MPV_EVENT_START_FILE => {
                let playlist_entry_id = if !ev.data.is_null() {
                    let sf = unsafe { &*(ev.data as *const mpv_event_start_file) };
                    sf.playlist_entry_id
                } else {
                    0
                };
                let _ = inner
                    .events_tx
                    .send(MpvEvent::StartFile { playlist_entry_id });
            }
            MPV_EVENT_FILE_LOADED => {
                let _ = inner.events_tx.send(MpvEvent::FileLoaded);
            }
            MPV_EVENT_END_FILE => {
                let (reason, error, playlist_entry_id) = if !ev.data.is_null() {
                    let ef = unsafe { &*(ev.data as *const mpv_event_end_file) };
                    let err = if ef.error < 0 {
                        Some(inner.api.error_message(ef.error))
                    } else {
                        None
                    };
                    (
                        EndFileReason::from_raw(ef.reason),
                        err,
                        ef.playlist_entry_id,
                    )
                } else {
                    (EndFileReason::Eof, None, 0)
                };
                let _ = inner.events_tx.send(MpvEvent::EndFile {
                    reason,
                    error,
                    playlist_entry_id,
                });
            }
            MPV_EVENT_SEEK => {
                let _ = inner.events_tx.send(MpvEvent::Seek);
            }
            MPV_EVENT_PLAYBACK_RESTART => {
                let _ = inner.events_tx.send(MpvEvent::PlaybackRestart);
            }
            MPV_EVENT_VIDEO_RECONFIG => {
                let _ = inner.events_tx.send(MpvEvent::VideoReconfig);
            }
            MPV_EVENT_CLIENT_MESSAGE => {
                if !ev.data.is_null() {
                    let cm = unsafe { &*(ev.data as *const mpv_event_client_message) };
                    let mut args = Vec::new();
                    if cm.num_args > 0 && !cm.args.is_null() {
                        let ptrs =
                            unsafe { std::slice::from_raw_parts(cm.args, cm.num_args as usize) };
                        for &p in ptrs {
                            if !p.is_null() {
                                args.push(
                                    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned(),
                                );
                            }
                        }
                    }
                    let _ = inner.events_tx.send(MpvEvent::ClientMessage { args });
                }
            }
            MPV_EVENT_LOG_MESSAGE => {
                if !ev.data.is_null() {
                    let lm = unsafe { &*(ev.data as *const mpv_event_log_message) };
                    let prefix = if lm.prefix.is_null() {
                        String::new()
                    } else {
                        unsafe { CStr::from_ptr(lm.prefix) }
                            .to_string_lossy()
                            .into_owned()
                    };
                    let level = if lm.level.is_null() {
                        String::new()
                    } else {
                        unsafe { CStr::from_ptr(lm.level) }
                            .to_string_lossy()
                            .into_owned()
                    };
                    let text = if lm.text.is_null() {
                        String::new()
                    } else {
                        unsafe { CStr::from_ptr(lm.text) }
                            .to_string_lossy()
                            .into_owned()
                    };
                    let _ = inner.events_tx.send(MpvEvent::LogMessage {
                        prefix,
                        level,
                        text,
                    });
                }
            }
            MPV_EVENT_SHUTDOWN => {
                // Fail all pending async reply waiters immediately instead of letting them hang until timeout.
                let mut pending = lock_unpoisoned(&inner.pending_replies);
                for (_, tx) in pending.drain() {
                    let _ = tx.send(Err(MpvError::Api {
                        code: -1,
                        message: "mpv shut down before command reply".to_owned(),
                    }));
                }
                drop(pending);
                let _ = inner.events_tx.send(MpvEvent::Shutdown);
            }
            _ => {}
        }
    }
}
