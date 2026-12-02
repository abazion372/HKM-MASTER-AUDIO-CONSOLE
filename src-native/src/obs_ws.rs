//! Pure-Rust OBS WebSocket v5 Remote Client (Zero External WS/Crypto Crates).
//!
//! Implements:
//! - Minimal FIPS 180-4 SHA-256 + RFC 6455 WebSocket handshake & masked framing
//! - OBS WebSocket v5 challenge-response authentication (`Hello` -> `Identify`)
//! - Non-blocking background worker thread for live telemetry & transport control:
//!   Stream status/toggle, Record status/toggle, Program Scene switching.

use base64::Engine as _;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Default)]
pub struct ObsStatusSnapshot {
    pub connected: bool,
    pub connecting: bool,
    pub obs_version: String,
    pub streaming: bool,
    pub recording: bool,
    pub stream_timecode: String,
    pub record_timecode: String,
    pub current_scene: String,
    pub scenes: Vec<String>,
    pub last_error: Option<String>,
}

#[derive(Debug)]
enum ObsCmd {
    Connect {
        host: String,
        port: u16,
        password: String,
    },
    Disconnect,
    SetStream(bool),
    SetRecord(bool),
    SetScene(String),
    Shutdown,
}

pub struct ObsClient {
    tx: Sender<ObsCmd>,
    status: Arc<Mutex<ObsStatusSnapshot>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl ObsClient {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<ObsCmd>();
        let status = Arc::new(Mutex::new(ObsStatusSnapshot::default()));
        let status_bg = status.clone();

        let join = std::thread::Builder::new()
            .name("hkm-obs-ws".into())
            .stack_size(1024 * 1024)
            .spawn(move || worker_loop(rx, status_bg))
            .ok();

        Self { tx, status, join }
    }

    pub fn snapshot(&self) -> ObsStatusSnapshot {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn connect(&self, host: &str, port: u16, password: &str) {
        let _ = self.tx.send(ObsCmd::Connect {
            host: host.trim().to_string(),
            port,
            password: password.to_string(),
        });
    }

    pub fn disconnect(&self) {
        let _ = self.tx.send(ObsCmd::Disconnect);
    }

    pub fn set_streaming(&self, live: bool) {
        let _ = self.tx.send(ObsCmd::SetStream(live));
    }

    pub fn set_recording(&self, rec: bool) {
        let _ = self.tx.send(ObsCmd::SetRecord(rec));
    }

    pub fn set_scene(&self, name: &str) {
        let _ = self.tx.send(ObsCmd::SetScene(name.to_string()));
    }
}

impl Default for ObsClient {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ObsClient {
    fn drop(&mut self) {
        let _ = self.tx.send(ObsCmd::Shutdown);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn worker_loop(rx: Receiver<ObsCmd>, status: Arc<Mutex<ObsStatusSnapshot>>) {
    crate::win_rt::set_current_thread_below_normal();
    let mut ws: Option<WsConn> = None;
    let mut req_seq: u64 = 1;
    let mut last_poll = Instant::now() - Duration::from_secs(5);

    loop {
        let timeout = if ws.is_some() {
            Duration::from_millis(120)
        } else {
            Duration::from_millis(250)
        };

        match rx.recv_timeout(timeout) {
            Ok(cmd) => match cmd {
                ObsCmd::Shutdown => break,
                ObsCmd::Disconnect => {
                    ws = None;
                    if let Ok(mut st) = status.lock() {
                        *st = ObsStatusSnapshot::default();
                    }
                }
                ObsCmd::Connect {
                    host,
                    port,
                    password,
                } => {
                    ws = None;
                    if let Ok(mut st) = status.lock() {
                        *st = ObsStatusSnapshot {
                            connecting: true,
                            ..Default::default()
                        };
                    }
                    match connect_obs(&host, port, &password) {
                        Ok(mut conn) => {
                            let ver = poll_obs_version(&mut conn, &mut req_seq);
                            if let Ok(mut st) = status.lock() {
                                st.connected = true;
                                st.connecting = false;
                                st.obs_version = ver;
                                st.last_error = None;
                            }
                            let _ = poll_obs_status(&mut conn, &mut req_seq, &status);
                            last_poll = Instant::now();
                            ws = Some(conn);
                        }
                        Err(e) => {
                            if let Ok(mut st) = status.lock() {
                                st.connected = false;
                                st.connecting = false;
                                st.last_error = Some(e);
                            }
                        }
                    }
                }
                ObsCmd::SetStream(live) => {
                    if let Some(conn) = ws.as_mut() {
                        let req = if live { "StartStream" } else { "StopStream" };
                        if let Err(e) = obs_request(conn, &mut req_seq, req, None) {
                            if let Ok(mut st) = status.lock() {
                                st.last_error = Some(e);
                            }
                        } else {
                            let _ = poll_obs_status(conn, &mut req_seq, &status);
                        }
                    }
                }
                ObsCmd::SetRecord(rec) => {
                    if let Some(conn) = ws.as_mut() {
                        let req = if rec { "StartRecord" } else { "StopRecord" };
                        if let Err(e) = obs_request(conn, &mut req_seq, req, None) {
                            if let Ok(mut st) = status.lock() {
                                st.last_error = Some(e);
                            }
                        } else {
                            let _ = poll_obs_status(conn, &mut req_seq, &status);
                        }
                    }
                }
                ObsCmd::SetScene(name) => {
                    if let Some(conn) = ws.as_mut() {
                        let data = json!({ "sceneName": name });
                        if let Err(e) =
                            obs_request(conn, &mut req_seq, "SetCurrentProgramScene", Some(data))
                        {
                            if let Ok(mut st) = status.lock() {
                                st.last_error = Some(e);
                            }
                        } else {
                            let _ = poll_obs_status(conn, &mut req_seq, &status);
                        }
                    }
                }
            },
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        if let Some(conn) = ws.as_mut() {
            if last_poll.elapsed() >= Duration::from_millis(1200) {
                last_poll = Instant::now();
                if let Err(e) = poll_obs_status(conn, &mut req_seq, &status) {
                    ws = None;
                    if let Ok(mut st) = status.lock() {
                        st.connected = false;
                        st.connecting = false;
                        st.streaming = false;
                        st.recording = false;
                        st.last_error = Some(format!("OBS disconnected: {e}"));
                    }
                }
            }
        }
    }
}

struct WsConn {
    stream: TcpStream,
    mask_seed: u32,
}

impl WsConn {
    fn next_mask(&mut self) -> [u8; 4] {
        self.mask_seed = self
            .mask_seed
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        self.mask_seed.to_le_bytes()
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let len = payload.len();
        let mut hdr = Vec::with_capacity(14);
        hdr.push(0x80 | (opcode & 0x0F));
        if len < 126 {
            hdr.push(0x80 | (len as u8));
        } else if len <= u16::MAX as usize {
            hdr.push(0x80 | 126);
            hdr.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            hdr.push(0x80 | 127);
            hdr.extend_from_slice(&(len as u64).to_be_bytes());
        }
        let mask = self.next_mask();
        hdr.extend_from_slice(&mask);
        self.stream
            .write_all(&hdr)
            .map_err(|e| format!("WS header write: {e}"))?;

        let mut masked = Vec::with_capacity(len);
        for (i, &b) in payload.iter().enumerate() {
            masked.push(b ^ mask[i & 3]);
        }
        self.stream
            .write_all(&masked)
            .map_err(|e| format!("WS payload write: {e}"))?;
        self.stream
            .flush()
            .map_err(|e| format!("WS flush: {e}"))?;
        Ok(())
    }

    fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_frame(0x1, text.as_bytes())
    }

    fn read_text(&mut self) -> Result<String, String> {
        loop {
            let mut h2 = [0u8; 2];
            self.stream
                .read_exact(&mut h2)
                .map_err(|e| format!("WS read: {e}"))?;
            let opcode = h2[0] & 0x0F;
            let masked = (h2[1] & 0x80) != 0;
            let mut len = (h2[1] & 0x7F) as usize;
            if len == 126 {
                let mut b = [0u8; 2];
                self.stream
                    .read_exact(&mut b)
                    .map_err(|e| format!("WS len16: {e}"))?;
                len = u16::from_be_bytes(b) as usize;
            } else if len == 127 {
                let mut b = [0u8; 8];
                self.stream
                    .read_exact(&mut b)
                    .map_err(|e| format!("WS len64: {e}"))?;
                len = u64::from_be_bytes(b) as usize;
            }
            if len > 4 * 1024 * 1024 {
                return Err("WS frame too large".into());
            }
            let mut mask = [0u8; 4];
            if masked {
                self.stream
                    .read_exact(&mut mask)
                    .map_err(|e| format!("WS mask: {e}"))?;
            }
            let mut body = vec![0u8; len];
            if len > 0 {
                self.stream
                    .read_exact(&mut body)
                    .map_err(|e| format!("WS body: {e}"))?;
            }
            if masked {
                for (i, b) in body.iter_mut().enumerate() {
                    *b ^= mask[i & 3];
                }
            }
            match opcode {
                0x1 => {
                    return String::from_utf8(body)
                        .map_err(|e| format!("WS UTF-8 error: {e}"));
                }
                0x8 => return Err("OBS closed WebSocket connection".into()),
                0x9 => {
                    let _ = self.send_frame(0xA, &body);
                }
                0xA | 0x0 => continue,
                _ => continue,
            }
        }
    }
}

fn connect_obs(host: &str, port: u16, password: &str) -> Result<WsConn, String> {
    let target = if host.is_empty() { "127.0.0.1" } else { host };
    let addrs: Vec<_> = format!("{target}:{port}")
        .to_socket_addrs()
        .map_err(|e| format!("Cannot resolve OBS host '{target}:{port}': {e}"))?
        .collect();
    let addr = addrs
        .into_iter()
        .next()
        .ok_or_else(|| format!("No address resolved for '{target}:{port}'"))?;

    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map_err(|e| format!("OBS not reachable at {target}:{port} ({e})"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let key_bytes = (nanos ^ 0x484B_4D5F_4F42_5335u128).to_le_bytes();
    let ws_key = base64::engine::general_purpose::STANDARD.encode(key_bytes);

    let req = format!(
        "GET / HTTP/1.1\r\nHost: {target}:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {ws_key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("Handshake send failed: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("Handshake flush failed: {e}"))?;

    let mut reader = BufReader::new(
        stream
            .try_clone()
            .map_err(|e| format!("Socket clone failed: {e}"))?,
    );
    let mut status_line = String::new();
    reader
        .read_line(&mut status_line)
        .map_err(|e| format!("Handshake read failed: {e}"))?;
    if !status_line.contains("101") {
        return Err(format!("OBS rejected WebSocket upgrade: {}", status_line.trim()));
    }
    loop {
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|e| format!("Handshake header failed: {e}"))?;
        if line == "\r\n" || line == "\n" || line.is_empty() {
            break;
        }
    }
    drop(reader);

    let mut conn = WsConn {
        stream,
        mask_seed: (nanos as u32) ^ 0xA55A_33C3,
    };

    // Expect op: 0 Hello
    let hello_raw = conn.read_text()?;
    let hello: Value =
        serde_json::from_str(&hello_raw).map_err(|e| format!("OBS Hello JSON: {e}"))?;
    if hello.get("op").and_then(|v| v.as_u64()) != Some(0) {
        return Err("Unexpected OBS greeting".into());
    }

    let mut identify_data = json!({
        "rpcVersion": hello.pointer("/d/rpcVersion").and_then(|v| v.as_u64()).unwrap_or(1),
        "eventSubscriptions": 0
    });
    if let Some(auth_obj) = hello.pointer("/d/authentication") {
        let salt = auth_obj.get("salt").and_then(|v| v.as_str()).unwrap_or("");
        let challenge = auth_obj
            .get("challenge")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !salt.is_empty() && !challenge.is_empty() {
            let auth = compute_obs_auth(password, salt, challenge);
            identify_data["authentication"] = Value::String(auth);
        }
    }

    let identify_msg = json!({
        "op": 1,
        "d": identify_data
    });
    conn.send_text(&identify_msg.to_string())?;

    let ident_raw = conn.read_text()?;
    let ident: Value = serde_json::from_str(&ident_raw)
        .map_err(|_| "OBS authentication failed (check OBS WebSocket password)".to_string())?;
    if ident.get("op").and_then(|v| v.as_u64()) != Some(2) {
        return Err("OBS refused Identify (verify password & WebSocket v5 server enabled)".into());
    }

    Ok(conn)
}

pub(crate) fn compute_obs_auth(password: &str, salt: &str, challenge: &str) -> String {
    let mut step1 = String::with_capacity(password.len() + salt.len());
    step1.push_str(password);
    step1.push_str(salt);
    let secret = base64::engine::general_purpose::STANDARD.encode(sha256(step1.as_bytes()));

    let mut step2 = String::with_capacity(secret.len() + challenge.len());
    step2.push_str(&secret);
    step2.push_str(challenge);
    base64::engine::general_purpose::STANDARD.encode(sha256(step2.as_bytes()))
}

fn obs_request(
    conn: &mut WsConn,
    seq: &mut u64,
    request_type: &str,
    request_data: Option<Value>,
) -> Result<Value, String> {
    let rid = format!("hkm-{}", *seq);
    *seq = seq.wrapping_add(1);
    let mut d = json!({
        "requestType": request_type,
        "requestId": rid,
    });
    if let Some(data) = request_data {
        d["requestData"] = data;
    }
    let payload = json!({
        "op": 6,
        "d": d,
    });
    conn.send_text(&payload.to_string())?;

    for _ in 0..8 {
        let raw = conn.read_text()?;
        let val: Value =
            serde_json::from_str(&raw).map_err(|e| format!("OBS response JSON: {e}"))?;
        if val.get("op").and_then(|v| v.as_u64()) == Some(7)
            && val.pointer("/d/requestId").and_then(|v| v.as_str()) == Some(rid.as_str())
        {
            let ok = val
                .pointer("/d/requestStatus/result")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !ok {
                let comment = val
                    .pointer("/d/requestStatus/comment")
                    .and_then(|v| v.as_str())
                    .unwrap_or("request rejected");
                return Err(format!("OBS {request_type}: {comment}"));
            }
            return Ok(val
                .pointer("/d/responseData")
                .cloned()
                .unwrap_or(Value::Null));
        }
    }
    Err(format!("OBS {request_type} timed out"))
}

fn poll_obs_version(conn: &mut WsConn, seq: &mut u64) -> String {
    obs_request(conn, seq, "GetVersion", None)
        .ok()
        .and_then(|d| {
            d.get("obsVersion")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| "v30+".into())
}

fn poll_obs_status(
    conn: &mut WsConn,
    seq: &mut u64,
    status: &Arc<Mutex<ObsStatusSnapshot>>,
) -> Result<(), String> {
    let stream_d = obs_request(conn, seq, "GetStreamStatus", None)?;
    let rec_d = obs_request(conn, seq, "GetRecordStatus", None)?;
    let scene_d = obs_request(conn, seq, "GetSceneList", None)?;

    let streaming = stream_d
        .get("outputActive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let stream_tc = stream_d
        .get("outputTimecode")
        .and_then(|v| v.as_str())
        .unwrap_or("00:00:00")
        .chars()
        .take(8)
        .collect::<String>();

    let recording = rec_d
        .get("outputActive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let rec_tc = rec_d
        .get("outputTimecode")
        .and_then(|v| v.as_str())
        .unwrap_or("00:00:00")
        .chars()
        .take(8)
        .collect::<String>();

    let current_scene = scene_d
        .get("currentProgramSceneName")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut scenes: Vec<String> = scene_d
        .get("scenes")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.get("sceneName")
                        .and_then(|s| s.as_str())
                        .map(|s| s.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    scenes.reverse();

    if let Ok(mut st) = status.lock() {
        st.connected = true;
        st.connecting = false;
        st.streaming = streaming;
        st.recording = recording;
        st.stream_timecode = stream_tc;
        st.record_timecode = rec_tc;
        st.current_scene = current_scene;
        st.scenes = scenes;
        st.last_error = None;
    }
    Ok(())
}

/// Pure-Rust FIPS 180-4 SHA-256 (zero external crates).
pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64) * 8;
    let mut padded = Vec::with_capacity((data.len() + 9 + 63) & !63);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}
