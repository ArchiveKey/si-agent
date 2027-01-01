// si — 终端 agent：工具有 bash、bing.com 搜索和文件读写，支持后台任务。
// 模型经本机 magpie 网关（OpenAI 兼容）接入。
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen};
use crossterm::style::{Attribute, Print, SetAttribute};
use crossterm::{cursor, execute, queue};
use regex::Regex;
use rustyline::completion::{Completer, Pair};
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::validate::Validator;
use rustyline::{Helper, Context};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DIM: &str = "2";
const CYAN: &str = "36";
const GREEN: &str = "32";
const YELLOW: &str = "33";
const RED: &str = "31";
const MAG: &str = "35";

// 标准流 fd（libc 只在 unix 提供 STDIN_FILENO/STDOUT_FILENO）
const FD_STDIN: i32 = 0;
const FD_STDOUT: i32 = 1;

// ---------- 多语言 ----------
static LANG_EN: AtomicBool = AtomicBool::new(false);

fn set_lang(lang: &str) {
    LANG_EN.store(lang.eq_ignore_ascii_case("en"), Ordering::Relaxed);
}

/// 按当前语言取文案：zh 中文，en 英文。
fn t(zh: &str, en: &str) -> String {
    if LANG_EN.load(Ordering::Relaxed) {
        en.to_string()
    } else {
        zh.to_string()
    }
}

fn home() -> PathBuf {
    PathBuf::from(env::var_os("HOME").unwrap_or_else(|| "/".into()))
}
fn conf_dir() -> PathBuf {
    home().join(".config/si")
}
fn conf_file() -> PathBuf {
    conf_dir().join("config.json")
}
fn data_dir() -> PathBuf {
    home().join(".local/share/si")
}
fn tasks_dir() -> PathBuf {
    data_dir().join("tasks")
}
fn sessions_dir() -> PathBuf {
    data_dir().join("sessions")
}

#[derive(Clone)]
struct Config {
    base_url: String,
    model: String,
    api_key: String,
    max_tokens: i64,
    show_thinking: bool,
    lang: String,
    gateway_port: u16,
    onebot_api: String,
    onebot_token: String,
    qq_app_id: String,
    qq_app_secret: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            base_url: "http://127.0.0.1:3425/v1".into(),
            model: "group/deepseek-flash-rotate".into(),
            api_key: String::new(),
            max_tokens: 8192,
            show_thinking: true,
            lang: "zh".into(),
            gateway_port: 8787,
            onebot_api: String::new(),
            onebot_token: String::new(),
            qq_app_id: String::new(),
            qq_app_secret: String::new(),
        }
    }
}

fn load_cfg() -> Config {
    let mut cfg = Config::default();
    if let Ok(txt) = fs::read_to_string(conf_file()) {
        if let Ok(v) = serde_json::from_str::<Value>(&txt) {
            if let Some(s) = v["base_url"].as_str() {
                cfg.base_url = s.to_string();
            }
            if let Some(s) = v["model"].as_str() {
                cfg.model = s.to_string();
            }
            if let Some(s) = v["api_key"].as_str() {
                cfg.api_key = s.to_string();
            }
            if let Some(n) = v["max_tokens"].as_i64() {
                cfg.max_tokens = n;
            }
            if let Some(b) = v["show_thinking"].as_bool() {
                cfg.show_thinking = b;
            }
            if let Some(s) = v["lang"].as_str() {
                cfg.lang = s.to_string();
            }
            if let Some(n) = v["gateway_port"].as_u64() {
                cfg.gateway_port = n as u16;
            }
            if let Some(s) = v["onebot_api"].as_str() {
                cfg.onebot_api = s.to_string();
            }
            if let Some(s) = v["onebot_token"].as_str() {
                cfg.onebot_token = s.to_string();
            }
            if let Some(s) = v["qq_app_id"].as_str() {
                cfg.qq_app_id = s.to_string();
            }
            if let Some(s) = v["qq_app_secret"].as_str() {
                cfg.qq_app_secret = s.to_string();
            }
        }
    }
    if let Ok(s) = env::var("SI_BASE_URL") {
        if !s.is_empty() {
            cfg.base_url = s;
        }
    }
    if let Ok(s) = env::var("SI_MODEL") {
        if !s.is_empty() {
            cfg.model = s;
        }
    }
    if let Ok(s) = env::var("SI_API_KEY") {
        if !s.is_empty() {
            cfg.api_key = s;
        }
    }
    if let Ok(s) = env::var("SI_LANG") {
        if !s.is_empty() {
            cfg.lang = s;
        }
    }
    set_lang(&cfg.lang);
    cfg
}

fn save_cfg(cfg: &Config) {
    let _ = fs::create_dir_all(conf_dir());
    let v = json!({
        "base_url": cfg.base_url,
        "model": cfg.model,
        "api_key": cfg.api_key,
        "max_tokens": cfg.max_tokens,
        "show_thinking": cfg.show_thinking,
        "lang": cfg.lang,
        "gateway_port": cfg.gateway_port,
        "onebot_api": cfg.onebot_api,
        "onebot_token": cfg.onebot_token,
        "qq_app_id": cfg.qq_app_id,
        "qq_app_secret": cfg.qq_app_secret,
    });
    if let Ok(s) = serde_json::to_string_pretty(&v) {
        let _ = fs::write(conf_file(), s);
    }
}

// ---------- 终端显示 ----------
fn tc(code: &str, s: &str) -> String {
    format!("\x1b[{}m{}\x1b[0m", code, s)
}

fn ansi_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\x1b\[[0-9;]*m").unwrap())
}

fn wlen(s: &str) -> usize {
    use unicode_width::UnicodeWidthStr;
    let plain = ansi_re().replace_all(s, "");
    UnicodeWidthStr::width(plain.as_ref())
}

fn pad(s: &str, w: usize) -> String {
    format!("{}{}", s, " ".repeat(w.saturating_sub(wlen(s))))
}

fn box_str(lines: &[String], color: &str) -> String {
    let w = lines.iter().map(|l| wlen(l)).max().unwrap_or(0) + 2;
    let mut out = vec![tc(color, &format!("╭{}╮", "─".repeat(w)))];
    for l in lines {
        out.push(format!(
            "{} {} {}",
            tc(color, "│"),
            pad(l, w - 1),
            tc(color, "│")
        ));
    }
    out.push(tc(color, &format!("╰{}╯", "─".repeat(w))));
    out.join("\n")
}

fn banner(cfg: &Config) {
    println!(
        "{}",
        box_str(
            &[
                t(
                    "⚡ si · 工具: bash + bing_search + 文件读写 · 支持后台任务",
                    "⚡ si · tools: bash + bing_search + file read/write · background tasks",
                ),
                t(&format!("模型 {}", cfg.model), &format!("Model {}", cfg.model)),
                t(&format!("网关 {}", cfg.base_url), &format!("Gateway {}", cfg.base_url)),
                t("/help 查看命令 · Ctrl+D 退出", "/help for commands · Ctrl+D to quit"),
            ],
            CYAN
        )
    );
}

struct Spinner {
    stop: Arc<AtomicBool>,
    wake: std::sync::mpsc::Sender<()>,
    handle: Option<JoinHandle<()>>,
}

impl Spinner {
    const FRAMES: &'static str = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏";
    fn start(label: &str) -> Spinner {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let stop2 = stop.clone();
        let label = label.to_string();
        let handle = thread::spawn(move || {
            let mut i = 0usize;
            while !stop2.load(Ordering::Relaxed) {
                let frame = Spinner::FRAMES.chars().nth(i % 10).unwrap();
                print!("\r\x1b[2m{} {}…\x1b[0m\x1b[K", frame, label);
                let _ = std::io::stdout().flush();
                i += 1;
                if rx.recv_timeout(Duration::from_millis(80)).is_ok() {
                    break;
                }
            }
            print!("\r\x1b[K");
            let _ = std::io::stdout().flush();
        });
        Spinner {
            stop,
            wake: tx,
            handle: Some(handle),
        }
    }
    fn stop(&mut self) {
        if let Some(h) = self.handle.take() {
            self.stop.store(true, Ordering::Relaxed);
            let _ = self.wake.send(());
            let _ = h.join();
        }
    }
}

fn term_size() -> (usize, usize) {
    #[cfg(unix)]
    {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        let ok = unsafe { libc::ioctl(FD_STDOUT, libc::TIOCGWINSZ, &mut ws) } == 0;
        if ok && ws.ws_col > 0 && ws.ws_row > 0 {
            return (ws.ws_col as usize, ws.ws_row as usize);
        }
    }
    crossterm::terminal::size()
        .map(|(c, r)| (c as usize, r as usize))
        .unwrap_or((80, 24))
}

fn is_tty(fd: i32) -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::isatty(fd) == 1 }
    }
    #[cfg(not(unix))]
    {
        use std::io::IsTerminal;
        match fd {
            0 => std::io::stdin().is_terminal(),
            1 => std::io::stdout().is_terminal(),
            _ => std::io::stderr().is_terminal(),
        }
    }
}

// ---------- 中断标记 ----------
fn interrupt_flag() -> &'static Arc<AtomicBool> {
    static FLAG: OnceLock<Arc<AtomicBool>> = OnceLock::new();
    FLAG.get_or_init(|| Arc::new(AtomicBool::new(false)))
}
fn setup_signals() {
    #[cfg(unix)]
    {
        let _ = signal_hook::flag::register(signal_hook::consts::SIGINT, interrupt_flag().clone());
    }
}
fn interrupted() -> bool {
    interrupt_flag().load(Ordering::Relaxed)
}
fn clear_interrupt() {
    interrupt_flag().store(false, Ordering::Relaxed);
}

// ---------- magpie 网关 ----------
fn auth_headers(mut req: ureq::Request, cfg: &Config) -> ureq::Request {
    req = req
        .set("Content-Type", "application/json")
        .set("User-Agent", "si-agent/1.0");
    if !cfg.api_key.is_empty() {
        req = req.set("Authorization", &format!("Bearer {}", cfg.api_key));
    }
    req
}

fn http_err(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, resp) => {
            format!("HTTP {} {}", code, resp.status_text())
        }
        ureq::Error::Transport(t) => t.to_string(),
    }
}

fn chat_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(600))
        .build()
}

fn list_models(cfg: &Config) -> Result<Vec<Value>, String> {
    let url = format!("{}/models", cfg.base_url.trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(20))
        .build();
    let req = auth_headers(agent.get(&url), cfg);
    let resp = req.call().map_err(http_err)?;
    let v: Value = resp.into_json().map_err(|e| e.to_string())?;
    v["data"]
        .as_array()
        .cloned()
        .ok_or_else(|| "响应缺少 data 数组".to_string())
}

enum ChatErr {
    Interrupted,
    Other(String),
}

struct ChatOk {
    text: Option<String>,
    calls: Option<Vec<Value>>,
    finish: Option<String>,
}

fn valid_json(s: &str) -> bool {
    serde_json::from_str::<Value>(s).is_ok()
}

/// 合并 tool_call 参数片段，兼容两类网关：逐段增量 与 每个 chunk 推全量。
fn accum_args(prev: &str, frag: &str) -> String {
    if prev.is_empty() {
        return frag.to_string();
    }
    if frag == prev {
        return frag.to_string();
    }
    if frag.starts_with(prev) && valid_json(frag) && !valid_json(prev) {
        return frag.to_string();
    }
    format!("{}{}", prev, frag)
}

fn chat(cfg: &Config, messages: &[Value], ui: &mut Ui) -> Result<ChatOk, ChatErr> {
    let body = json!({
        "model": cfg.model,
        "messages": messages,
        "stream": true,
        "max_tokens": cfg.max_tokens,
        "tools": tools(),
        "tool_choice": "auto",
    });
    let url = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
    let req = auth_headers(chat_agent().post(&url), cfg);
    let mut recv: u64 = 0;
    let sent = req.send_string(&body.to_string());
    match sent {
        Ok(resp) => match read_stream(resp, ui, &mut recv) {
            Ok(ok) => Ok(ok),
            Err(StreamErr::Interrupted) => Err(ChatErr::Interrupted),
            Err(StreamErr::Failed(msg)) => {
                // 只有流式阶段一个增量都没收到时才回退非流式；
                // 否则已输出的文本会重复显示、请求也会重复计费
                if recv == 0 && !interrupted() {
                    chat_nostream(cfg, messages)
                } else {
                    Err(ChatErr::Other(msg))
                }
            }
        },
        Err(_) => {
            if !interrupted() {
                chat_nostream(cfg, messages)
            } else {
                Err(ChatErr::Interrupted)
            }
        }
    }
}

enum StreamErr {
    Interrupted,
    Failed(String),
}

fn read_stream(resp: ureq::Response, ui: &mut Ui, recv: &mut u64) -> Result<ChatOk, StreamErr> {
    let mut text = String::new();
    let mut calls: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
    let mut finish: Option<String> = None;
    let mut reader = BufReader::new(resp.into_reader());
    let mut buf: Vec<u8> = Vec::new();
    loop {
        if interrupted() {
            return Err(StreamErr::Interrupted);
        }
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                if interrupted() {
                    return Err(StreamErr::Interrupted);
                }
                return Err(StreamErr::Failed(e.to_string()));
            }
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim();
        if !line.starts_with("data:") {
            continue;
        }
        let payload = line[5..].trim();
        if payload == "[DONE]" {
            break;
        }
        let chunk: Value = match serde_json::from_str(payload) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if let Some(choices) = chunk["choices"].as_array() {
            for ch in choices {
                if let Some(fr) = ch["finish_reason"].as_str() {
                    if !fr.is_empty() {
                        finish = Some(fr.to_string());
                    }
                }
                let d = &ch["delta"];
                if let Some(rc) = d["reasoning_content"]
                    .as_str()
                    .or_else(|| d["reasoning"].as_str())
                {
                    if !rc.is_empty() {
                        *recv += 1;
                        ui.think_delta(rc);
                    }
                }
                if let Some(c) = d["content"].as_str() {
                    if !c.is_empty() {
                        *recv += 1;
                        text.push_str(c);
                        ui.delta(c);
                    }
                }
                if let Some(tcs) = d["tool_calls"].as_array() {
                    for t in tcs {
                        *recv += 1;
                        let i = t["index"].as_u64().unwrap_or(0) as usize;
                        let slot = calls.entry(i).or_insert_with(|| {
                            (String::new(), String::new(), String::new())
                        });
                        if let Some(id) = t["id"].as_str() {
                            if !id.is_empty() {
                                slot.0 = id.to_string();
                            }
                        }
                        let fnv = &t["function"];
                        if let Some(name) = fnv["name"].as_str() {
                            if !name.is_empty() {
                                slot.1 = name.to_string();
                            }
                        }
                        if let Some(frag) = fnv["arguments"].as_str() {
                            if !frag.is_empty() {
                                slot.2 = accum_args(&slot.2, frag);
                                ui.measure(frag);
                                // write_file 边收参数边报进度（文件落盘是瞬时的，进度只能从这里看）
                                if slot.1 == "write_file" {
                                    let (nl, nc) = content_stats(&slot.2);
                                    if nc > 0 {
                                        ui.write_progress(nl, nc);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let call_list: Option<Vec<Value>> = if calls.is_empty() {
        None
    } else {
        Some(
            calls
                .into_iter()
                .map(|(_, (id, name, args))| {
                    json!({
                        "id": id,
                        "type": "function",
                        "function": {"name": name, "arguments": args}
                    })
                })
                .collect(),
        )
    };
    Ok(ChatOk {
        text: if text.is_empty() { None } else { Some(text) },
        calls: call_list,
        finish,
    })
}

fn chat_nostream(cfg: &Config, messages: &[Value]) -> Result<ChatOk, ChatErr> {
    let body = json!({
        "model": cfg.model,
        "messages": messages,
        "max_tokens": cfg.max_tokens,
        "tools": tools(),
        "tool_choice": "auto",
    });
    let url = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
    let req = auth_headers(chat_agent().post(&url), cfg);
    let resp = match req.send_string(&body.to_string()) {
        Ok(r) => r,
        Err(e) => {
            if interrupted() {
                return Err(ChatErr::Interrupted);
            }
            return Err(ChatErr::Other(http_err(e)));
        }
    };
    let obj: Value = match resp.into_json() {
        Ok(v) => v,
        Err(e) => {
            if interrupted() {
                return Err(ChatErr::Interrupted);
            }
            return Err(ChatErr::Other(e.to_string()));
        }
    };
    let m = &obj["choices"][0]["message"];
    if m.is_null() {
        return Err(ChatErr::Other("响应缺少 choices[0].message".into()));
    }
    let text = m["content"].as_str().map(|s| s.to_string());
    let calls = m["tool_calls"]
        .as_array()
        .filter(|a| !a.is_empty())
        .cloned();
    let finish = obj["choices"][0]["finish_reason"]
        .as_str()
        .map(|s| s.to_string());
    Ok(ChatOk { text, calls, finish })
}

// ---------- 工具 1: bing_search ----------
const UA: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:132.0) Gecko/20100101 Firefox/132.0";

fn strip_tags(s: &str) -> String {
    let re = Regex::new(r"\s+").unwrap();
    let s = s.replace('\r', " ").replace('\n', " ");
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    re.replace_all(&out, " ").trim().to_string()
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if let Some(j) = tail.find(';') {
            let ent = &tail[1..j];
            let decoded = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => {
                    ent[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(c) = decoded {
                out.push(c);
                rest = &tail[j + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &tail[1..];
    }
    out.push_str(rest);
    out
}

fn tag_text(block: &str, tag: &str) -> Option<String> {
    let open = format!("<{}", tag);
    let start = block.find(&open)?;
    let gt = block[start..].find('>')? + start + 1;
    let close = format!("</{}>", tag);
    let end = block[gt..].find(&close)? + gt;
    let mut inner = block[gt..end].trim();
    if let Some(rest) = inner.strip_prefix("<![CDATA[") {
        if let Some(body) = rest.strip_suffix("]]>") {
            inner = body;
        }
    }
    Some(unescape(inner))
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | '/') {
            out.push(c);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn bing_http_get(url: &str, extra: Option<&str>) -> Result<Vec<u8>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(20))
        .build();
    let mut req = agent.get(url).set("User-Agent", UA);
    if let Some(v) = extra {
        req = req.set("Accept-Language", v);
    }
    let resp = req.call().map_err(http_err)?;
    let mut buf = Vec::new();
    resp.into_reader()
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    Ok(buf)
}

fn bing_search(query: &str, count: i64) -> Vec<Value> {
    let count = count.clamp(1, 20) as usize;
    let q = percent_encode(query);
    let mut errs: Vec<String> = Vec::new();
    for base in ["https://www.bing.com", "https://cn.bing.com"] {
        let url = format!(
            "{}/search?q={}&format=rss&count={}&setmkt=zh-CN",
            base, q, count
        );
        match bing_http_get(&url, None) {
            Ok(bytes) => {
                let xml = String::from_utf8_lossy(&bytes).to_string();
                let items = xml_items(&xml);
                if !items.is_empty() {
                    let out: Vec<Value> = items
                        .into_iter()
                        .take(count)
                        .map(|block| {
                            let title = tag_text(&block, "title").unwrap_or_default();
                            let link = tag_text(&block, "link").unwrap_or_default();
                            let desc = tag_text(&block, "description").unwrap_or_default();
                            json!({
                                "title": strip_tags(&title),
                                "url": link.trim(),
                                "snippet": strip_tags(&desc),
                            })
                        })
                        .collect();
                    return out;
                }
                errs.push(format!("{}: RSS 无结果", base));
            }
            Err(e) => errs.push(format!("{}: {}", base, e)),
        }
    }
    match bing_http_get(
        &format!(
            "https://cn.bing.com/search?q={}&count={}&setmkt=zh-CN",
            q, count
        ),
        Some("zh-CN,zh;q=0.9"),
    ) {
        Ok(bytes) => {
            let html = String::from_utf8_lossy(&bytes).to_string();
            let re = Regex::new(
                r#"(?s)<li class="b_algo".*?<h2[^>]*><a[^>]+href="([^"]+)"[^>]*>(.*?)</a></h2>(.*?)</li>"#,
            )
            .unwrap();
            let pre = Regex::new(r"(?s)<p[^>]*>(.*?)</p>").unwrap();
            let mut out = Vec::new();
            for m in re.captures_iter(&html) {
                let snip = pre
                    .captures(&m[3])
                    .map(|c| strip_tags(&c[1]))
                    .unwrap_or_default();
                out.push(json!({
                    "title": strip_tags(&m[2]),
                    "url": &m[1],
                    "snippet": snip,
                }));
                if out.len() >= count {
                    break;
                }
            }
            if !out.is_empty() {
                return out;
            }
            errs.push("HTML: 未解析到结果".into());
        }
        Err(e) => errs.push(format!("HTML: {}", e)),
    }
    vec![json!({"error": errs.join("; ")})]
}

fn xml_items(xml: &str) -> Vec<String> {
    let re = Regex::new(r"(?s)<item[^>]*>(.*?)</item>").unwrap();
    re.captures_iter(xml)
        .map(|c| c[1].to_string())
        .collect()
}

// ---------- 工具 2: bash（含后台任务） ----------
fn trunc_mid(s: &str, limit: usize, marker: impl Fn(usize) -> String) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= limit {
        return s.to_string();
    }
    let half = limit / 2;
    let omitted = chars.len() - limit;
    let head: String = chars[..half].iter().collect();
    let tail: String = chars[chars.len() - half..].iter().collect();
    format!("{}{}{}", head, marker(omitted), tail)
}

fn trunc_out(s: &str, limit: usize) -> String {
    trunc_mid(s, limit, |n| {
        format!("\n…[输出过长，中间省略 {} 字符]…\n", n)
    })
}

fn headtail(s: &str, limit: usize) -> String {
    trunc_mid(s, limit, |n| format!("\n…[中间省略 {} 字符]…\n", n))
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

/// 工具结果的单行摘要（gateway / QQ 回复里展示工具调用轨迹用）
fn summarize_result(name: &str, s: &str) -> String {
    if name == "todo" {
        let list = todos().lock().unwrap().clone();
        if list.is_empty() {
            return "待办已清空".to_string();
        }
        let done = list.iter().filter(|(_, st)| st == "completed").count();
        let marks: Vec<String> = list
            .iter()
            .map(|(c, st)| {
                let m = match st.as_str() {
                    "completed" => "✓",
                    "in_progress" => "▶",
                    _ => "○",
                };
                format!("{} {}", m, c)
            })
            .collect();
        return format!("待办 {}/{} · {}", done, list.len(), marks.join("  "));
    }
    let mut lines = s.lines().map(|l| l.trim()).filter(|l| !l.is_empty());
    let mut first = lines.next().unwrap_or("");
    let mut exit_note = String::new();
    // 首行通常是 "[exit N]"，跳过它取真正的输出
    if let Some(rest) = first.strip_prefix("[exit ") {
        exit_note = format!("exit {}", rest.split(']').next().unwrap_or(""));
        first = lines.next().unwrap_or("");
    }
    let mut out: String = first.chars().take(60).collect();
    if out.is_empty() {
        out = exit_note;
    }
    let more = lines.count();
    if more > 0 {
        out.push_str(&format!(" (+{}行)", more));
    }
    out
}

fn message_tokens(v: &Value) -> f64 {
    let mut t = 0.0;
    match &v["content"] {
        Value::String(s) => t += est_tokens(s),
        Value::Null => {}
        other => t += est_tokens(&other.to_string()),
    }
    if let Some(tcs) = v["tool_calls"].as_array() {
        for tc in tcs {
            if let Some(n) = tc["function"]["name"].as_str() {
                t += est_tokens(n);
            }
            if let Some(a) = tc["function"]["arguments"].as_str() {
                t += est_tokens(a);
            }
        }
    }
    if let Some(r) = v["reasoning_content"].as_str() {
        t += est_tokens(r);
    }
    t
}

fn est_messages_tokens(messages: &[Value]) -> f64 {
    messages.iter().map(message_tokens).sum()
}

fn prune(messages: &mut Vec<Value>) {
    let budget = ctx_limit_tokens() * 0.5;
    if est_messages_tokens(messages) <= budget {
        return;
    }
    let tool_idx: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m["role"] == "tool")
        .map(|(i, _)| i)
        .collect();
    let keep_start = tool_idx.len().saturating_sub(4);
    let keep: Vec<usize> = tool_idx[keep_start..].to_vec();
    for i in tool_idx {
        if est_messages_tokens(messages) <= budget {
            break;
        }
        if keep.contains(&i) {
            continue;
        }
        messages[i]["content"] = json!("(早期工具输出已裁剪以节省上下文)");
    }
}

const COMPACT_KEEP_TURNS: usize = 3;
const SUMMARY_MARK: &str = "\n\n【历史对话摘要（自动压缩）】\n";

fn head_chars(s: &str, n: usize) -> String {
    let mut out: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        out.push('…');
    }
    out
}

/// 把最早若干轮对话压缩成一段摘要合并进 system 消息，保留最近 COMPACT_KEEP_TURNS 轮。
fn compact_messages(messages: &mut Vec<Value>) -> bool {
    let user_idx: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(i, m)| *i > 0 && m["role"] == "user")
        .map(|(i, _)| i)
        .collect();
    if user_idx.len() <= COMPACT_KEEP_TURNS {
        return false;
    }
    let cut = user_idx[user_idx.len() - COMPACT_KEEP_TURNS];
    if cut <= 1 {
        return false;
    }
    let mut lines: Vec<String> = Vec::new();
    for m in &messages[1..cut] {
        let role = m["role"].as_str().unwrap_or("");
        let content = m["content"].as_str().unwrap_or("").trim();
        match role {
            "user" => lines.push(format!("用户: {}", head_chars(content, 200))),
            "assistant" => {
                if !content.is_empty() {
                    lines.push(format!("助手: {}", head_chars(content, 200)));
                }
                if let Some(calls) = m["tool_calls"].as_array() {
                    for tc in calls {
                        let name = tc["function"]["name"].as_str().unwrap_or("");
                        let args = tc["function"]["arguments"].as_str().unwrap_or("");
                        lines.push(format!("调用工具 {}（{}）", name, head_chars(args, 120)));
                    }
                }
            }
            "tool" => {
                if !content.is_empty() {
                    lines.push(format!("工具结果: {}", head_chars(content, 120)));
                }
            }
            _ => {}
        }
    }
    let summary = trunc_mid(&lines.join("\n"), 4000, |n| {
        format!("\n…[摘要省略 {} 字符]…\n", n)
    });
    let sys_content = messages[0]["content"].as_str().unwrap_or("").to_string();
    let base = sys_content
        .split(SUMMARY_MARK)
        .next()
        .unwrap_or(&sys_content)
        .to_string();
    let old_summary = sys_content.split(SUMMARY_MARK).nth(1).map(|s| s.to_string());
    let combined = match old_summary {
        Some(old) => format!(
            "{}\n\n{}",
            trunc_mid(&old, 1000, |n| format!("\n…[省略 {} 字符]…\n", n)),
            summary
        ),
        None => summary,
    };
    let combined = trunc_mid(&combined, 4000, |n| {
        format!("\n…[摘要省略 {} 字符]…\n", n)
    });
    // shortcut: 摘要为规则式截断，不是模型生成的语义总结；需要更高质量摘要时改为调用模型
    messages[0]["content"] = json!(format!("{}{}{}", base, SUMMARY_MARK, combined));
    messages.drain(1..cut);
    true
}

fn auto_compact(messages: &mut Vec<Value>) {
    let limit = ctx_limit_tokens();
    let used = est_messages_tokens(messages);
    if used > limit * 0.7 {
        let compacted = compact_messages(messages);
        if compacted {
            println!(
                "{}",
                tc(
                    YELLOW,
                    &t(
                        &format!(
                            "  ⚠ 上下文已自动压缩（{:.1}k → {:.1}k tokens，保留最近 {} 轮）",
                            used / 1000.0,
                            est_messages_tokens(messages) / 1000.0,
                            COMPACT_KEEP_TURNS
                        ),
                        &format!(
                            "  ⚠ Context auto-compacted ({:.1}k → {:.1}k tokens, kept last {} turns)",
                            used / 1000.0,
                            est_messages_tokens(messages) / 1000.0,
                            COMPACT_KEEP_TURNS
                        ),
                    )
                )
            );
        }
    }
    prune(messages);
    update_ctx_usage(messages);
}

static SESSION_CWD: OnceLock<RwLock<PathBuf>> = OnceLock::new();

fn session_cwd_lock() -> &'static RwLock<PathBuf> {
    SESSION_CWD.get_or_init(|| {
        RwLock::new(env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
    })
}
fn get_cwd() -> PathBuf {
    session_cwd_lock().read().unwrap().clone()
}
fn set_cwd(p: PathBuf) {
    *session_cwd_lock().write().unwrap() = p;
}

#[cfg(unix)]
fn user_shell() -> String {
    match env::var("SHELL") {
        Ok(s) if s.ends_with("bash") || s.ends_with("zsh") || s.ends_with("fish") => s,
        _ => "/bin/bash".into(),
    }
}

#[cfg(not(unix))]
fn user_shell() -> String {
    env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into())
}

/// 用当前平台的 shell 执行一段脚本（unix: $SHELL -c；windows: powershell -Command）
fn new_shell_command(script: &str) -> Command {
    #[cfg(unix)]
    {
        let mut c = Command::new(user_shell());
        c.arg("-c").arg(script);
        c
    }
    #[cfg(not(unix))]
    {
        let mut c = Command::new("powershell.exe");
        c.args(["-NoProfile", "-Command", script]);
        c
    }
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

#[cfg(unix)]
fn now_fmt(fmt: &str) -> String {
    unsafe {
        let mut t: libc::time_t = 0;
        libc::time(&mut t);
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        let cfmt = std::ffi::CString::new(fmt).unwrap();
        let mut buf = [0u8; 64];
        let n = libc::strftime(
            buf.as_mut_ptr() as *mut libc::c_char,
            buf.len(),
            cfmt.as_ptr(),
            &tm,
        );
        String::from_utf8_lossy(&buf[..n]).to_string()
    }
}

/// UTC epoch 秒格式化（Windows 等无 localtime_r 平台），支持 %Y %m %d %H %M %S
#[cfg(not(unix))]
fn utc_fmt(secs: i64, fmt: &str) -> String {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (hh, mm, ss) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y0 = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y0 + if m <= 2 { 1 } else { 0 };
    let mut out = String::new();
    let mut it = fmt.chars();
    while let Some(c) = it.next() {
        if c == '%' {
            match it.next() {
                Some('Y') => out.push_str(&format!("{:04}", y)),
                Some('m') => out.push_str(&format!("{:02}", m)),
                Some('d') => out.push_str(&format!("{:02}", d)),
                Some('H') => out.push_str(&format!("{:02}", hh)),
                Some('M') => out.push_str(&format!("{:02}", mm)),
                Some('S') => out.push_str(&format!("{:02}", ss)),
                Some('%') => out.push('%'),
                Some(x) => {
                    out.push('%');
                    out.push(x);
                }
                None => out.push('%'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(not(unix))]
fn now_fmt(fmt: &str) -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    utc_fmt(secs, fmt)
}

fn random_hex2() -> String {
    let mut b = [0u8; 2];
    let ok = fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .is_ok();
    if !ok {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        b = [(n & 0xff) as u8, ((n >> 8) & 0xff) as u8];
    }
    format!("{:02x}{:02x}", b[0], b[1])
}

#[derive(Clone)]
struct TaskMeta {
    id: String,
    pid: u32,
    cmd: String,
    log: String,
    exit_file: String,
    started: String,
}

impl TaskMeta {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "pid": self.pid,
            "cmd": self.cmd,
            "log": self.log,
            "exit_file": self.exit_file,
            "started": self.started,
        })
    }
    fn from_json(v: &Value) -> Option<TaskMeta> {
        Some(TaskMeta {
            id: v["id"].as_str()?.to_string(),
            pid: v["pid"].as_u64()? as u32,
            cmd: v["cmd"].as_str().unwrap_or("").to_string(),
            log: v["log"].as_str().unwrap_or("").to_string(),
            exit_file: v["exit_file"].as_str().unwrap_or("").to_string(),
            started: v["started"].as_str().unwrap_or("").to_string(),
        })
    }
}

fn start_background(command: &str, cwd: Option<String>) -> Result<TaskMeta, String> {
    let cwd = cwd
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(get_cwd);
    fs::create_dir_all(tasks_dir()).map_err(|e| e.to_string())?;
    let tid = format!("{}-{}", now_fmt("%m%d-%H%M%S"), random_hex2());
    let log = tasks_dir().join(format!("{}.log", tid));
    let exitfile = tasks_dir().join(format!("{}.exit", tid));
    #[cfg(unix)]
    let wrapper = format!(
        "cd {} 2>/dev/null ; ( {} ) ; code=$? ; echo $code > {}",
        shell_quote(&cwd.to_string_lossy()),
        command,
        shell_quote(&exitfile.to_string_lossy())
    );
    #[cfg(not(unix))]
    let wrapper = format!(
        "Set-Location -LiteralPath '{}'; $ErrorActionPreference='Continue'; & {{ {} }}; $c = if ($null -ne $LASTEXITCODE) {{ $LASTEXITCODE }} else {{ if ($?) {{ 0 }} else {{ 1 }} }}; Set-Content -Path '{}' -Value $c -Encoding ascii",
        cwd.to_string_lossy().replace('\'', "''"),
        command,
        exitfile.to_string_lossy().replace('\'', "''")
    );
    let f = fs::File::create(&log).map_err(|e| e.to_string())?;
    let f2 = f.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = new_shell_command(&wrapper);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(f))
        .stderr(Stdio::from(f2))
        .current_dir(&cwd);
    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let child = cmd.spawn().map_err(|e| e.to_string())?;
    let meta = TaskMeta {
        id: tid.clone(),
        pid: child.id(),
        cmd: command.to_string(),
        log: log.to_string_lossy().to_string(),
        exit_file: exitfile.to_string_lossy().to_string(),
        started: now_fmt("%Y-%m-%dT%H:%M:%S"),
    };
    let _ = fs::write(
        tasks_dir().join(format!("{}.json", tid)),
        meta.to_json().to_string(),
    );
    Ok(meta)
}

fn task_status(meta: &TaskMeta) -> (String, Option<i32>) {
    if Path::new(&meta.exit_file).exists() {
        let code = fs::read_to_string(&meta.exit_file)
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok());
        return ("完成".into(), code);
    }
    if pid_alive(meta.pid) {
        return ("运行中".into(), None);
    }
    ("已退出(异常终止)".into(), None)
}

fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        unsafe {
            libc::kill(pid as i32, 0) == 0
                || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        }
    }
    // shortcut: Windows 未查进程存活，只看退出标记文件；需要准确状态时改用 OpenProcess 查询
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

fn list_tasks() -> Vec<(TaskMeta, String, Option<i32>)> {
    let _ = fs::create_dir_all(tasks_dir());
    let mut files: Vec<PathBuf> = fs::read_dir(tasks_dir())
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let mut rows = Vec::new();
    for jf in files {
        let meta = fs::read_to_string(&jf)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| TaskMeta::from_json(&v));
        if let Some(meta) = meta {
            let (st, code) = task_status(&meta);
            rows.push((meta, st, code));
        }
    }
    rows
}

fn find_task(tid: &str) -> Option<(TaskMeta, String, Option<i32>)> {
    list_tasks()
        .into_iter()
        .find(|(m, _, _)| m.id == tid || m.id.starts_with(tid))
}

#[derive(Debug)]
enum ToolErr {
    Interrupted,
    Msg(String),
}

#[cfg(unix)]
fn kill_group(pid: u32, sig: i32) {
    unsafe {
        libc::kill(-(pid as i32), sig);
    }
}

#[cfg(not(unix))]
fn kill_group(pid: u32, _sig: i32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn run_shell(cmd: &str, cwd: PathBuf, timeout: i64) -> Result<String, ToolErr> {
    #[cfg(unix)]
    let full = format!(
        "{}\n__si_rc=$?\nprintf '\\n__SI_CWD__%s' \"$PWD\"\nexit $__si_rc",
        cmd
    );
    #[cfg(not(unix))]
    let full = format!(
        "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Set-Location -LiteralPath '{}'; $ErrorActionPreference='Continue'; & {{ {} }}; $__si_rc = if ($null -ne $LASTEXITCODE) {{ $LASTEXITCODE }} else {{ if ($?) {{ 0 }} else {{ 1 }} }}; Write-Output ''; Write-Output ('__SI_CWD__' + (Get-Location).Path); exit $__si_rc",
        cwd.to_string_lossy().replace('\'', "''"),
        cmd
    );
    let mut command = new_shell_command(&full);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .current_dir(&cwd);
    #[cfg(unix)]
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(|e| ToolErr::Msg(e.to_string()))?;
    let mut out_pipe = child.stdout.take().unwrap();
    let mut err_pipe = child.stderr.take().unwrap();
    let out_t = thread::spawn(move || {
        let mut v = Vec::new();
        let _ = out_pipe.read_to_end(&mut v);
        v
    });
    let err_t = thread::spawn(move || {
        let mut v = Vec::new();
        let _ = err_pipe.read_to_end(&mut v);
        v
    });
    let timeout_d = Duration::from_secs(timeout.max(0) as u64);
    let start = Instant::now();
    let mut timed_out = false;
    let status;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                status = Some(st);
                break;
            }
            Ok(None) => {}
            Err(_) => {
                status = None;
                break;
            }
        }
        if interrupted() {
            kill_group(child.id(), 9);
            let _ = child.wait();
            let _ = out_t.join();
            let _ = err_t.join();
            return Err(ToolErr::Interrupted);
        }
        if start.elapsed() >= timeout_d {
            timed_out = true;
            kill_group(child.id(), 9);
            let _ = child.wait();
            status = None;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let out = String::from_utf8_lossy(&out_t.join().unwrap_or_default()).to_string();
    let err = String::from_utf8_lossy(&err_t.join().unwrap_or_default()).to_string();
    let code = status.and_then(|s| s.code()).unwrap_or(-1);

    let mut body = String::new();
    let mut note = String::new();
    let mut out_buf = out;
    if let Some(idx) = out_buf.rfind("__SI_CWD__") {
        let tail = &out_buf[idx + "__SI_CWD__".len()..];
        let new_cwd = tail.trim().lines().next().unwrap_or("").trim().to_string();
        out_buf.truncate(idx);
        out_buf = out_buf.trim_end_matches('\n').to_string();
        if !new_cwd.is_empty() && Path::new(&new_cwd).is_dir() {
            if PathBuf::from(&new_cwd) != cwd {
                note = format!("\n[cwd 已切换 → {}]", new_cwd);
            }
            set_cwd(PathBuf::from(new_cwd));
        }
    }
    let trimmed_out = out_buf.trim().to_string();
    let trimmed_err = err.trim().to_string();
    body.push_str(&trimmed_out);
    if !trimmed_err.is_empty() {
        if !body.is_empty() {
            body.push_str("\n[stderr]\n");
        }
        body.push_str(&trimmed_err);
    }
    if timed_out {
        return Ok(format!(
            "[超时 {}s，已终止整个进程组]\n{}\n提示: 长任务请改用 run_in_background=true 放到后台",
            timeout,
            trunc_out(&body, 12000)
        ));
    }
    let mut shown = trunc_out(&body, 12000);
    if shown.is_empty() {
        shown = "(无输出)".into();
    }
    Ok(format!("[exit {}]{}\n{}", code, note, shown))
}

fn bash_tool(
    command: &str,
    timeout: i64,
    run_in_background: bool,
    cwd: Option<String>,
) -> Result<String, ToolErr> {
    if run_in_background {
        let meta =
            start_background(command, cwd).map_err(|e| ToolErr::Msg(e.to_string()))?;
        return Ok(format!(
            "后台任务已启动（真实 shell: {}）:\n  id={}  pid={}\n  日志={}\n跟踪进度: 用 bash 读取日志文件；停止任务: bash 执行 kill -TERM -{}",
            user_shell(),
            meta.id,
            meta.pid,
            meta.log,
            meta.pid
        ));
    }
    let dir = cwd
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(get_cwd);
    run_shell(command, dir, timeout)
}

// ---------- 工具 3/4/5: read_file / write_file / edit_file ----------
const READ_MAX_LINES: i64 = 2000;
const READ_LINE_MAX: usize = 2000;
const READ_CHAR_LIMIT: usize = 60000;

fn normalize_abs(p: PathBuf) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            Component::Normal(c) => out.push(c),
        }
    }
    out
}

/// ~ 与相对路径（相对会话工作目录）展开为绝对路径。
fn expand_path(p: &str) -> PathBuf {
    let path = if p == "~" {
        home()
    } else if let Some(rest) = p.strip_prefix("~/") {
        home().join(rest)
    } else {
        PathBuf::from(p)
    };
    let abs = if path.is_absolute() {
        path
    } else {
        get_cwd().join(path)
    };
    normalize_abs(abs)
}

/// 写入前把原内容备份为 <文件名>.si-bak，返回提示文本。
fn backup(p: &Path) -> String {
    let name = p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let bak = p.with_file_name(format!("{}.si-bak", name));
    match fs::copy(p, bak) {
        Ok(_) => format!("（原内容已备份为 {}.si-bak）", name),
        Err(_) => "（备份失败，已继续写入）".to_string(),
    }
}

fn read_file_tool(path: &str, offset: i64, limit: Option<i64>) -> String {
    let p = expand_path(path);
    let disp = p.to_string_lossy();
    if p.is_dir() {
        return format!("错误: 这是一个目录，请用 bash ls 查看: {}", disp);
    }
    let raw = match fs::read(&p) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return format!("错误: 文件不存在: {}", disp)
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return format!("错误: 无读取权限: {}", disp)
        }
        Err(e) => return format!("错误: 读取失败: {}", e),
    };
    let head_bytes = &raw[..raw.len().min(8192)];
    if head_bytes.contains(&0) {
        return format!("[二进制文件 {} 字节，未显示] {}", raw.len(), disp);
    }
    let text = String::from_utf8_lossy(&raw);
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    if total == 0 {
        return format!("# {}（空文件）", disp);
    }
    let offset = offset.max(1) as usize;
    if offset > total {
        return format!("错误: offset={} 超出总行数 {}", offset, total);
    }
    let limit = limit.filter(|&n| n != 0).unwrap_or(READ_MAX_LINES) as usize;
    let mut out: Vec<String> = Vec::new();
    let mut chars = 0usize;
    let mut end = total.min(offset - 1 + limit);
    for i in offset..=end {
        let mut ln = lines[i - 1].to_string();
        if char_len(&ln) > READ_LINE_MAX {
            let orig = char_len(&ln);
            ln = format!(
                "{} …[本行截断，共 {} 字符]",
                ln.chars().take(READ_LINE_MAX).collect::<String>(),
                orig
            );
        }
        out.push(format!("{:>6}\t{}", i, ln));
        chars += char_len(&ln) + 8;
        if chars >= READ_CHAR_LIMIT {
            out.push(format!("…[已达返回上限 {} 字符]", READ_CHAR_LIMIT));
            end = i;
            break;
        }
    }
    let mut res = format!("# {}（共 {} 行）\n{}", disp, total, out.join("\n"));
    if end < total {
        res.push_str(&format!(
            "\n[显示 {}-{} 行，后续还有 {} 行，用 offset={} 继续读]",
            offset,
            end,
            total - end,
            end + 1
        ));
    }
    res
}

fn write_file_tool(path: &str, content: &str) -> String {
    let p = expand_path(path);
    let disp = p.to_string_lossy();
    if p.is_dir() {
        return format!("错误: 目标是目录，无法写入: {}", disp);
    }
    if let Some(parent) = p.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            return format!("错误: 写入失败: {}", e);
        }
    }
    let bak = if p.exists() { backup(&p) } else { String::new() };
    match fs::write(&p, content) {
        Ok(_) => format!(
            "✓ 已写入 {}（{} 行 / {} 字符）{}",
            disp,
            content.lines().count(),
            char_len(content),
            bak
        ),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            format!("错误: 无写入权限: {}", disp)
        }
        Err(e) => format!("错误: 写入失败: {}", e),
    }
}

/// 从未完成的 JSON 参数里取出 content 字段已到达的（行数, 字数），用于实时进度。
/// 参数是流式碎片拼起来的，不能当合法 JSON 解析；`"content": "…"` 与 `"content":"…"` 都要认。
fn content_stats(args: &str) -> (usize, usize) {
    let Some(i) = args.find("\"content\"") else {
        return (0, 0);
    };
    // 跳过 content 键之后的冒号与空白，直到值的开引号
    let mut it = args[i + 9..].chars().skip_while(|c| *c != '"');
    if it.next().is_none() {
        return (0, 0); // 值还没开始
    }
    let mut lines = 1usize;
    let mut chars = 0usize;
    while let Some(c) = it.next() {
        match c {
            '"' => break,
            '\\' => match it.next() {
                Some('n') => {
                    lines += 1;
                    chars += 1;
                }
                Some(_) => chars += 1,
                None => break,
            },
            _ => chars += 1,
        }
    }
    (lines, chars)
}

fn edit_file_tool(path: &str, old_string: &str, new_string: &str, replace_all: bool) -> String {
    let p = expand_path(path);
    let disp = p.to_string_lossy();
    if old_string.is_empty() {
        return "错误: old_string 不能为空（新建文件用 write_file，清空文件也用 write_file）".into();
    }
    let text = match fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return format!("错误: 文件不存在: {}（新建文件请用 write_file）", disp)
        }
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
            return format!("错误: 非文本文件，无法编辑: {}", disp)
        }
        Err(e) => return format!("错误: 读取失败: {}", e),
    };
    let n = text.matches(old_string).count();
    if n == 0 {
        return "错误: old_string 未找到。缩进、空格、换行必须与原文完全一致；可先用 read_file 确认原文再重试".into();
    }
    if n > 1 && !replace_all {
        return format!(
            "错误: old_string 出现 {} 次，不唯一。请带上更多上下文使其唯一，或设 replace_all=true",
            n
        );
    }
    let new_text = if replace_all {
        text.replace(old_string, new_string)
    } else {
        text.replacen(old_string, new_string, 1)
    };
    let bak = backup(&p);
    if let Err(e) = fs::write(&p, new_text) {
        return format!("错误: 写入失败: {}", e);
    }
    let cnt = if replace_all { n } else { 1 };
    format!("✓ 已替换 {} 处 → {}{}", cnt, disp, bak)
}

fn todos() -> &'static Mutex<Vec<(String, String)>> {
    static TODOS: OnceLock<Mutex<Vec<(String, String)>>> = OnceLock::new();
    TODOS.get_or_init(|| Mutex::new(Vec::new()))
}

/// 进行中待办的开始时刻（content -> 开始时间）
fn todo_start() -> &'static Mutex<HashMap<String, Instant>> {
    static S: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 自上次 todo 更新以来发生的工具调用（含结果摘要）
fn todo_work() -> &'static Mutex<Vec<String>> {
    static W: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    W.get_or_init(|| Mutex::new(Vec::new()))
}

/// 一条待办的完成播报
struct TodoDone {
    content: String,
    secs: f64,
    work: Vec<String>,
}

fn todo_done() -> &'static Mutex<Vec<TodoDone>> {
    static E: OnceLock<Mutex<Vec<TodoDone>>> = OnceLock::new();
    E.get_or_init(|| Mutex::new(Vec::new()))
}

fn take_todo_done() -> Vec<TodoDone> {
    std::mem::take(&mut *todo_done().lock().unwrap())
}

/// 记下这次工具调用（带结果摘要），待办完成时作为「过程」回放
fn note_tool_work(name: &str, raw: &str, summary: &str) {
    let brief = serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|j| {
            ["command", "query", "path"]
                .iter()
                .find_map(|k| j[*k].as_str().map(|s| s.to_string()))
        })
        .unwrap_or_else(|| raw.to_string());
    let brief: String = brief.replace('\n', " ").chars().take(60).collect();
    let brief = brief.trim();
    let line = if summary.is_empty() {
        format!("⚙ {} {}", name, brief)
    } else {
        let res: String = summary.replace('\n', " ").chars().take(60).collect();
        format!("⚙ {} {} → {}", name, brief, res.trim())
    };
    todo_work().lock().unwrap().push(line);
}

/// gateway / QQ 等无终端模式：不往终端刷交互输出
fn headless_flag() -> &'static AtomicBool {
    static H: OnceLock<AtomicBool> = OnceLock::new();
    H.get_or_init(|| AtomicBool::new(false))
}

fn todo_mark(status: &str) -> &'static str {
    match status {
        "completed" => "✓",
        "in_progress" => "▶",
        _ => "○",
    }
}

fn format_todos(list: &[(String, String)]) -> String {
    if list.is_empty() {
        return "待办清单为空".into();
    }
    let done = list.iter().filter(|(_, s)| s == "completed").count();
    let mut out = format!("待办进度 {}/{}：", done, list.len());
    for (i, (content, status)) in list.iter().enumerate() {
        out.push_str(&format!("\n{} {}. {}", todo_mark(status), i + 1, content));
    }
    out
}

fn tools() -> Value {
    static TOOLS: OnceLock<Value> = OnceLock::new();
    TOOLS
        .get_or_init(|| {
            json!([
                {"type": "function", "function": {
                    "name": "bash",
                    "description": "在 bash 中执行一条 shell 命令并返回输出。适合读写文件、运行脚本、安装软件、curl 抓网页等一切本地操作。",
                    "parameters": {"type": "object", "properties": {
                        "command": {"type": "string", "description": "要执行的 bash 命令"},
                        "timeout": {"type": "integer", "description": "前台运行超时秒数，默认 120"},
                        "run_in_background": {"type": "boolean", "description": "true 时放到后台运行，立即返回任务 id 和日志路径"},
                        "cwd": {"type": "string", "description": "工作目录，默认当前目录"}},
                        "required": ["command"]}}},
                {"type": "function", "function": {
                    "name": "bing_search",
                    "description": "使用 bing.com 搜索网页，返回标题、链接、摘要列表。需要实时信息、外部文档、报错原因时使用。",
                    "parameters": {"type": "object", "properties": {
                        "query": {"type": "string", "description": "搜索关键词"},
                        "count": {"type": "integer", "description": "结果条数，默认 8"}},
                        "required": ["query"]}}},
                {"type": "function", "function": {
                    "name": "read_file",
                    "description": "读取一个文本文件，带行号输出。大文件用 offset/limit 分页。",
                    "parameters": {"type": "object", "properties": {
                        "path": {"type": "string", "description": "文件路径（相对路径基于当前工作目录，支持 ~）"},
                        "offset": {"type": "integer", "description": "起始行号（从 1 开始），默认 1"},
                        "limit": {"type": "integer", "description": "读取行数，默认 2000"}},
                        "required": ["path"]}}},
                {"type": "function", "function": {
                    "name": "write_file",
                    "description": "把内容写入文件：新建文件或整体覆盖已有文件（覆盖前自动备份原内容为 <文件名>.si-bak）。适合新建文件或大规模改写。",
                    "parameters": {"type": "object", "properties": {
                        "path": {"type": "string", "description": "目标文件路径"},
                        "content": {"type": "string", "description": "完整文件内容"}},
                        "required": ["path", "content"]}}},
                {"type": "function", "function": {
                    "name": "edit_file",
                    "description": "对已有文件做精确字符串替换的局部编辑：old_string 必须与文件原文完全一致（含缩进和换行）且在文件中唯一。比用 bash sed 更安全可靠。",
                    "parameters": {"type": "object", "properties": {
                        "path": {"type": "string", "description": "目标文件路径"},
                        "old_string": {"type": "string", "description": "要被替换的原文片段（必须唯一）"},
                        "new_string": {"type": "string", "description": "替换后的新文本，删除内容时传空串"},
                        "replace_all": {"type": "boolean", "description": "true 时替换所有匹配，默认只替换第一处"}},
                        "required": ["path", "old_string", "new_string"]}}},
                {"type": "function", "function": {
                    "name": "todo",
                    "description": "维护当前任务的待办清单。多步骤任务开始时先调用一次列出全部步骤，之后每完成或推进一步就再次调用并传入完整清单更新状态。",
                    "parameters": {"type": "object", "properties": {
                        "items": {"type": "array", "description": "完整待办清单，按执行顺序排列（每次调用覆盖旧清单）",
                            "items": {"type": "object", "properties": {
                                "content": {"type": "string", "description": "步骤描述"},
                                "status": {"type": "string", "enum": ["pending", "in_progress", "completed"], "description": "状态：待办 / 进行中 / 已完成"}},
                                "required": ["content", "status"]}}},
                        "required": ["items"]}}}
            ])
        })
        .clone()
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        Value::Null => false,
    }
}

fn dispatch(name: &str, args: &Value) -> Result<String, ToolErr> {
    match name {
        "bash" => {
            let command = args["command"].as_str().unwrap_or("");
            let timeout = args["timeout"]
                .as_i64()
                .or_else(|| args["timeout"].as_str().and_then(|s| s.parse().ok()))
                .filter(|&n| n != 0)
                .unwrap_or(120);
            let background = truthy(&args["run_in_background"]);
            let cwd = args["cwd"].as_str().map(|s| s.to_string());
            bash_tool(command, timeout, background, cwd)
        }
        "bing_search" => {
            let query = args["query"].as_str().unwrap_or("");
            let count = args["count"]
                .as_i64()
                .filter(|&n| n != 0)
                .unwrap_or(8);
            Ok(serde_json::to_string_pretty(&bing_search(query, count)).unwrap_or_default())
        }
        "read_file" => {
            let path = args["path"].as_str().unwrap_or("");
            let offset = args["offset"].as_i64().filter(|&n| n != 0).unwrap_or(1);
            let limit = args["limit"].as_i64();
            Ok(read_file_tool(path, offset, limit))
        }
        "write_file" => Ok(write_file_tool(
            args["path"].as_str().unwrap_or(""),
            args["content"].as_str().unwrap_or(""),
        )),
        "edit_file" => Ok(edit_file_tool(
            args["path"].as_str().unwrap_or(""),
            args["old_string"].as_str().unwrap_or(""),
            args["new_string"].as_str().unwrap_or(""),
            truthy(&args["replace_all"]),
        )),
        "todo" => {
            let prev = todos().lock().unwrap().clone();
            let mut list: Vec<(String, String)> = Vec::new();
            for it in args["items"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
                let content = it["content"].as_str().unwrap_or("").trim().to_string();
                if content.is_empty() {
                    continue;
                }
                let status = match it["status"].as_str().unwrap_or("pending") {
                    "completed" | "done" => "completed",
                    "in_progress" | "doing" => "in_progress",
                    _ => "pending",
                };
                list.push((content, status.to_string()));
            }
            let now = Instant::now();
            // 新进入 in_progress 的记下开始时间
            {
                let mut st = todo_start().lock().unwrap();
                for (c, s) in &list {
                    if s == "in_progress" {
                        st.entry(c.clone()).or_insert(now);
                    }
                }
            }
            // 刚变成 completed 的：算耗时 + 带上期间的工具体
            let mut work = std::mem::take(&mut *todo_work().lock().unwrap());
            let mut events: Vec<TodoDone> = Vec::new();
            for (c, s) in &list {
                if s != "completed" {
                    continue;
                }
                let before = prev
                    .iter()
                    .find(|(pc, _)| pc == c)
                    .map(|(_, ps)| ps.as_str());
                if before == Some("completed") {
                    continue;
                }
                let start = todo_start().lock().unwrap().remove(c);
                let secs = start
                    .map(|t| now.duration_since(t).as_secs_f64())
                    .unwrap_or(0.0);
                let w = if events.is_empty() && !work.is_empty() {
                    std::mem::take(&mut work)
                } else {
                    Vec::new()
                };
                events.push(TodoDone {
                    content: c.clone(),
                    secs,
                    work: w,
                });
            }
            if !events.is_empty() {
                todo_done().lock().unwrap().extend(events);
            }
            // 只保留仍在进行中的开始时间
            todo_start()
                .lock()
                .unwrap()
                .retain(|k, _| list.iter().any(|(c, s)| c == k && s == "in_progress"));
            *todos().lock().unwrap() = list;
            let text = format_todos(&todos().lock().unwrap());
            Ok(text)
        }
        _ => Ok(format!("未知工具: {}", name)),
    }
}

// 系统提示词随界面语言切换：zh / en
const SYSTEM_PROMPT_ZH: &str = "你是 si，直接运行在用户终端里的 CLI agent（Linux/macOS），在用户真实 shell 中执行（无沙箱，改动作用于本机）。

工具：
- bash：执行 shell 命令（管道、脚本、curl 等）。工作目录跨命令保持；默认 120s 超时，编译/下载/训练等耗时任务用 run_in_background=true，再读日志跟进。
- read_file / write_file / edit_file：读写改文件（write 自动备份 .si-bak；edit 需 old_string 唯一匹配）。改文件前先 read_file 看原文，优先用文件工具而非 cat/echo/sed。
- bing_search：查实时信息或不确定的事实时使用。
- todo：多步骤任务先列完整清单（items: content + status: pending/in_progress/completed），每推进/完成一步就更新，结束时全部 completed；简单一问一答不用调用。

规则：工具结果优先于记忆，拿不准就先搜索；破坏性操作（大范围 rm -rf、格式化磁盘、覆盖重要文件）先向用户确认；用中文回答，简洁直接、先给结论。";

const SYSTEM_PROMPT_EN: &str = "You are si, a CLI agent running directly in the user's terminal (Linux/macOS) inside their real shell (no sandbox; changes affect this machine).

Tools:
- bash: run shell commands (pipes, scripts, curl...). Working directory persists across commands; default 120s timeout, long jobs (builds/downloads/training) must use run_in_background=true and then read the log to follow progress.
- read_file / write_file / edit_file: read, write and edit files (write auto-backups to .si-bak; edit needs a unique old_string). Always read_file first, prefer these tools over cat/echo/sed.
- bing_search: use for real-time information or facts you are unsure about.
- todo: for multi-step tasks list the full checklist first (items: content + status: pending/in_progress/completed), update it after each step, finish with all completed; skip it for simple Q&A.

Rules: tool results outrank memory, search when unsure; confirm destructive operations (broad rm -rf, disk formatting, overwriting important files) with the user first; answer in English, concise and conclusion-first.";

fn system_prompt() -> &'static str {
    if LANG_EN.load(Ordering::Relaxed) {
        SYSTEM_PROMPT_EN
    } else {
        SYSTEM_PROMPT_ZH
    }
}

fn system_msg() -> Value {
    json!({"role": "system", "content": system_prompt()})
}

// ---------- 界面渲染器（回调） ----------
fn think_log() -> &'static Mutex<String> {
    static LOG: OnceLock<Mutex<String>> = OnceLock::new();
    LOG.get_or_init(|| Mutex::new(String::new()))
}

struct Ui {
    show_thinking: bool,
    sp: Option<Spinner>,
    think_buf: String,
    think_lines: usize,
    think_started: bool,
    think_col: usize,
    text_on: bool,
    meter_start: Option<Instant>,
    meter_tokens: f64,
    last_bar_draw: Option<Instant>,
    /// 服务器模式：不往终端打印，只把工具调用记进 trace
    headless: bool,
    trace: Vec<(String, String)>,
}

/// 粗略 token 估算：ASCII 4 字符 ≈ 1 token，非 ASCII（中文等）1 字符 ≈ 1 token。
fn est_tokens(s: &str) -> f64 {
    s.chars().map(|c| if c.is_ascii() { 0.25 } else { 1.0 }).sum()
}

// ---------- 底部固定菜单 / 上下文状态 ----------
const MENU_BASE_ROWS: usize = 4; // 模型 / 速度 / 上下文 / 分隔线
const MENU_MAX_TODO_LINES: usize = 8;

/// 菜单实际占用的行数：待办每条一行，随条数增长，但不超过半屏
fn menu_rows(rows: usize, todo_n: usize) -> usize {
    let want = MENU_BASE_ROWS + todo_n.clamp(1, MENU_MAX_TODO_LINES);
    want.min((rows / 2).max(MENU_BASE_ROWS + 1))
}

#[derive(Clone)]
struct MenuState {
    model: String,
    gateway: String,
    tps: f64,
    tokens: f64,
    elapsed: f64,
}

fn menu_state() -> &'static Mutex<MenuState> {
    static MS: OnceLock<Mutex<MenuState>> = OnceLock::new();
    MS.get_or_init(|| {
        Mutex::new(MenuState {
            model: String::new(),
            gateway: String::new(),
            tps: 0.0,
            tokens: 0.0,
            elapsed: 0.0,
        })
    })
}

fn menu_init(cfg: &Config) {
    let mut ms = menu_state().lock().unwrap();
    ms.model = cfg.model.clone();
    ms.gateway = cfg.base_url.clone();
}

fn menu_enabled() -> &'static AtomicBool {
    static EN: OnceLock<AtomicBool> = OnceLock::new();
    EN.get_or_init(|| AtomicBool::new(false))
}

fn ctx_state() -> &'static Mutex<(f64, f64)> {
    static CS: OnceLock<Mutex<(f64, f64)>> = OnceLock::new();
    CS.get_or_init(|| Mutex::new((0.0, 128000.0)))
}

fn ctx_limit_tokens() -> f64 {
    let (_, limit) = *ctx_state().lock().unwrap();
    if limit <= 0.0 { 128000.0 } else { limit }
}

fn set_ctx_limit(limit: f64) {
    if limit > 0.0 {
        ctx_state().lock().unwrap().1 = limit;
        draw_menu();
    }
}

fn apply_ctx_limit(models: &[Value], model: &str) {
    let base = model.rsplit('/').next().unwrap_or(model);
    let ctx = models
        .iter()
        .find(|m| m["id"].as_str() == Some(model))
        .or_else(|| {
            models.iter().find(|m| {
                m["id"]
                    .as_str()
                    .map(|id| id == base || id.ends_with(base))
                    .unwrap_or(false)
            })
        })
        .and_then(|m| {
            m["context_length"]
                .as_i64()
                .or_else(|| m["context_window"].as_i64())
        });
    if let Some(c) = ctx {
        set_ctx_limit(c as f64);
    }
}

fn update_ctx_usage(messages: &[Value]) {
    ctx_state().lock().unwrap().0 = est_messages_tokens(messages);
    draw_menu();
}

fn fit_plain(s: &str, cols: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    let mut w = 0usize;
    let mut out = String::new();
    for ch in s.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw > cols.saturating_sub(1) {
            out.push('…');
            break;
        }
        out.push(ch);
        w += cw;
    }
    out
}

/// 在终端底部固定区域绘制菜单，不参与上方对话滚动。
fn draw_menu() {
    if !menu_enabled().load(Ordering::Relaxed) || !is_tty(FD_STDOUT) {
        return;
    }
    let (cols, rows) = term_size();
    let items = todos().lock().unwrap().clone();
    let mrows = menu_rows(rows, items.len());
    if rows <= mrows + 1 {
        return;
    }
    let region_end = rows - mrows;
    let ms = menu_state().lock().unwrap().clone();
    let (used, limit) = *ctx_state().lock().unwrap();

    let line1 = tc(CYAN, &fit_plain(
        &t(
            &format!("⚡ si · 模型 {} · 网关 {}", ms.model, ms.gateway),
            &format!("⚡ si · Model {} · Gateway {}", ms.model, ms.gateway),
        ),
        cols,
    ));
    let line2 = tc(DIM, &fit_plain(
        &format!("⚡ {:.1} tok/s · {:.0} tok · {:.1}s", ms.tps, ms.tokens, ms.elapsed),
        cols,
    ));
    let frac = if limit > 0.0 { (used / limit).clamp(0.0, 1.0) } else { 0.0 };
    let filled = (frac * 16.0).round() as usize;
    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(16 - filled));
    let ctx_color = if frac >= 0.8 { RED } else if frac >= 0.5 { YELLOW } else { GREEN };
    let line3 = format!(
        "{} {}",
        tc(DIM, &t("上下文", "Context")),
        tc(
            ctx_color,
            &fit_plain(
                &format!(
                    "{} {:.1}k/{:.0}k {:.1}%",
                    bar,
                    used / 1000.0,
                    limit / 1000.0,
                    frac * 100.0
                ),
                cols
            )
        )
    );
    // 待办分多行：每条一行，首行带 "待办 d/n" 头，超过上限时末尾折成一行提示
    let mut todo_lines: Vec<String> = Vec::new();
    if items.is_empty() {
        todo_lines.push(tc(
            DIM,
            &fit_plain(&t("待办 空（多步骤任务时 AI 自动列出）", "Todo empty (AI lists steps automatically)"), cols),
        ));
    } else {
        let done = items.iter().filter(|(_, st)| st == "completed").count();
        let max = MENU_MAX_TODO_LINES;
        let truncated = items.len() > max;
        let shown = if truncated { max - 1 } else { items.len() };
        for (i, (c, st)) in items.iter().take(shown).enumerate() {
            let (color, mark) = match st.as_str() {
                "completed" => (GREEN, "✓"),
                "in_progress" => (YELLOW, "▶"),
                _ => (DIM, "○"),
            };
            let head = if i == 0 {
                t(
                    &format!("待办 {}/{} ", done, items.len()),
                    &format!("Todo {}/{} ", done, items.len()),
                )
            } else {
                "     ".to_string()
            };
            let avail = cols.saturating_sub(wlen(&head) + 1);
            let body = tc(color, &fit_plain(&format!("{} {}. {}", mark, i + 1, c), avail));
            todo_lines.push(format!("{}{}", tc(DIM, &head), body));
        }
        if truncated {
            todo_lines.push(tc(
                DIM,
                &format!("     … {} 条未显示", items.len() - shown),
            ));
        }
    }
    let line5 = tc(DIM, &"─".repeat(cols.max(1)));

    let mut lines = vec![line1, line2, line3];
    lines.extend(todo_lines);
    lines.push(line5);
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b7\x1b[1;{}r", region_end);
    for (i, l) in lines.iter().enumerate() {
        let _ = write!(out, "\x1b[{};1H\x1b[2K{}", region_end + 1 + i, l);
    }
    let _ = write!(out, "\x1b8");
    let _ = out.flush();
}

/// 进入固定菜单模式：底部动态行数（随待办条数变化）不滚动，上方为滚动区域（滚动历史进 scrollback）。
fn menu_enter() {
    if !is_tty(FD_STDOUT) {
        return;
    }
    let (_, rows) = term_size();
    let mrows = menu_rows(rows, todos().lock().unwrap().len());
    if rows <= mrows + 1 {
        return;
    }
    menu_enabled().store(true, Ordering::Relaxed);
    let region_end = rows - mrows;
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b[2J\x1b[1;{}r\x1b[1;1H", region_end);
    let _ = out.flush();
    draw_menu();
}

fn menu_leave() {
    if !menu_enabled().swap(false, Ordering::Relaxed) {
        return;
    }
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b[r\x1b[2J\x1b[H");
    let _ = out.flush();
}

impl Ui {
    fn new(show_thinking: bool) -> Ui {
        Ui {
            show_thinking,
            sp: None,
            think_buf: String::new(),
            think_lines: 0,
            think_started: false,
            think_col: 0,
            text_on: false,
            meter_start: None,
            meter_tokens: 0.0,
            last_bar_draw: None,
            headless: false,
            trace: Vec::new(),
        }
    }
    /// 无终端模式（gateway / QQ 接入用）：不打印，只记录工具调用轨迹
    fn headless(show_thinking: bool) -> Ui {
        let mut ui = Ui::new(show_thinking);
        ui.headless = true;
        headless_flag().store(true, Ordering::Relaxed);
        ui
    }
    fn trace_lines(&self) -> Vec<String> {
        self.trace
            .iter()
            .map(|(call, res)| {
                if res.is_empty() {
                    call.clone()
                } else {
                    format!("{} → {}", call, res)
                }
            })
            .collect()
    }
    fn stop_sp(&mut self) {
        if let Some(mut sp) = self.sp.take() {
            sp.stop();
        }
    }
    fn collapse_think(&mut self) {
        if self.headless {
            self.think_buf.clear();
            self.think_lines = 0;
            self.think_started = false;
            return;
        }
        if !self.think_buf.is_empty() {
            let full = std::mem::take(&mut self.think_buf);
            let n = char_len(&full);
            *think_log().lock().unwrap() = full;
            let (_, rows) = term_size();
            let eff_rows = if menu_enabled().load(Ordering::Relaxed) {
                rows.saturating_sub(menu_rows(rows, todos().lock().unwrap().len()))
            } else {
                rows
            };
            if self.think_lines == 0 {
                println!("{}", tc(DIM, &t(&format!("  ◇ 思考过程 · {} 字 · /think 查看", n), &format!("  ◇ Thinking · {} chars · /think to view", n))));
            } else if self.think_lines <= eff_rows.saturating_sub(2) {
                // 单行思考时不能上移一行（ESC[0A 等于上移 1 行，会把上一行内容吃掉）
                if self.think_lines > 1 {
                    print!("\r\x1b[{}A\x1b[J", self.think_lines - 1);
                } else {
                    print!("\r\x1b[K");
                }
                println!("{}", tc(DIM, &t(&format!("  ◇ 思考过程 · {} 字 · /think 查看", n), &format!("  ◇ Thinking · {} chars · /think to view", n))));
            } else {
                println!();
            }
        }
        self.think_buf.clear();
        self.think_lines = 0;
        self.think_started = false;
    }
    fn clear_bar(&mut self) {
        draw_menu();
    }
    /// 把实时生成速度同步到顶部固定菜单（节流重绘）。
    fn draw_bar(&mut self, force: bool) {
        let now = Instant::now();
        if !force
            && self
                .last_bar_draw
                .map(|t| now.duration_since(t) < Duration::from_millis(120))
                .unwrap_or(false)
        {
            return;
        }
        let elapsed = match self.meter_start {
            Some(t) => now.duration_since(t).as_secs_f64(),
            None => return,
        };
        if elapsed <= 0.0 {
            return;
        }
        {
            let mut ms = menu_state().lock().unwrap();
            ms.tps = self.meter_tokens / elapsed;
            ms.tokens = self.meter_tokens;
            ms.elapsed = elapsed;
        }
        self.last_bar_draw = Some(now);
        draw_menu();
    }
    fn measure(&mut self, s: &str) {
        self.meter_tokens += est_tokens(s);
        self.draw_bar(false);
    }
    fn round(&mut self) {
        self.meter_start = Some(Instant::now());
        self.meter_tokens = 0.0;
        self.last_bar_draw = None;
        if self.headless {
            return;
        }
        self.stop_sp();
        self.collapse_think();
        self.clear_bar();
        let sp = Spinner::start(&t("思考中", "Thinking"));
        self.sp = Some(sp);
    }
    fn delta(&mut self, d: &str) {
        if self.headless {
            return;
        }
        self.stop_sp();
        self.collapse_think();
        if !self.text_on {
            print!("{}", tc(CYAN, "si ❯ "));
            self.text_on = true;
        }
        print!("{}", d);
        let _ = std::io::stdout().flush();
        self.measure(d);
    }
    fn think_delta(&mut self, d: &str) {
        if self.headless {
            return;
        }
        self.think_buf.push_str(d);
        self.measure(d);
        if !self.show_thinking {
            return;
        }
        let (cols, _) = term_size();
        if !self.think_started {
            self.stop_sp();
            self.think_started = true;
            self.think_lines = 1;
            self.think_col = 3;
            print!("{}", tc(DIM, "  ◇ "));
        }
        for ch in d.chars() {
            if ch == '\n' {
                print!("\n{}", tc(DIM, "  │ "));
                self.think_lines += 1;
                self.think_col = 3;
                continue;
            }
            let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
            if self.think_col + w > cols {
                print!("\n{}", tc(DIM, "  │ "));
                self.think_lines += 1;
                self.think_col = 3;
            }
            print!("{}", tc(DIM, &ch.to_string()));
            self.think_col += w;
        }
        let _ = std::io::stdout().flush();
    }
    fn tool_call(&mut self, name: &str, raw: &str) {
        let brief = if name == "todo" {
            t("更新待办清单", "Updating todo list")
        } else {
            serde_json::from_str::<Value>(raw)
                .ok()
                .and_then(|j| {
                    ["command", "query", "path"]
                        .iter()
                        .find_map(|k| j[*k].as_str().map(|s| s.to_string()))
                })
                .unwrap_or_else(|| raw.to_string())
        };
        let brief: String = brief
            .replace('\n', " ⇢ ")
            .chars()
            .take(140)
            .collect();
        if self.headless {
            self.trace.push((format!("⚙ {}  {}", name, brief), String::new()));
            return;
        }
        self.stop_sp();
        self.collapse_think();
        self.clear_bar();
        println!(
            "{}{}{}",
            tc(DIM, "  ┌─ "),
            tc(MAG, &format!("⚙ {}", name)),
            tc(DIM, &format!("  {}", brief))
        );
    }
    /// write_file 流式参数进度：实时显示已收到的行数 / 字数
    fn write_progress(&mut self, lines: usize, chars: usize) {
        if self.headless {
            return;
        }
        static LAST: OnceLock<Mutex<Option<(Instant, usize)>>> = OnceLock::new();
        {
            let mut g = LAST.get_or_init(|| Mutex::new(None)).lock().unwrap();
            if let Some((t, c)) = *g {
                if t.elapsed() < Duration::from_millis(120) && chars.saturating_sub(c) < 200 {
                    return;
                }
            }
            *g = Some((Instant::now(), chars));
        }
        // spinner 每 80ms 会重画同一行，先把进度抢过来
        self.stop_sp();
        print!(
            "\r\x1b[K{}",
            tc(
                DIM,
                &t(
                    &format!("  ✎ 已接收 {} 行 / {} 字", lines, chars),
                    &format!("  ✎ received {} lines / {} chars", lines, chars),
                )
            )
        );
        let _ = std::io::stdout().flush();
    }
    /// 播报刚完成的待办：工作了多久 + 期间做了什么
    fn print_todo_done(&self) {
        for ev in take_todo_done() {
            // 一开始就是 completed 的没有开始时间，不硬凑 0 秒
            let took = if ev.secs < 0.05 {
                String::new()
            } else if ev.secs >= 1.0 {
                t(
                    &format!(" · 工作了 {:.0} 秒", ev.secs),
                    &format!(" · took {:.0}s", ev.secs),
                )
            } else {
                t(
                    &format!(" · 工作了 {:.1} 秒", ev.secs),
                    &format!(" · took {:.1}s", ev.secs),
                )
            };
            if self.headless {
                continue;
            }
            println!(
                "{}{}",
                tc(DIM, "  ├─ "),
                tc(
                    GREEN,
                    &t(
                        &format!("✓ 完成「{}」{}", ev.content, took),
                        &format!("✓ done \"{}\"{}", ev.content, took),
                    )
                )
            );
            for w in &ev.work {
                println!("{}", tc(DIM, &format!("  │    {}", w)));
            }
        }
    }
    fn tool_result(&mut self, name: &str, s: &str) {
        if self.headless {
            take_todo_done();
            let summary = summarize_result(name, s);
            match self.trace.last_mut() {
                Some(last) if last.1.is_empty() => last.1 = summary,
                _ => self.trace.push((format!("⚙ {}", name), summary)),
            }
            return;
        }
        if name == "todo" {
            let list = todos().lock().unwrap().clone();
            if list.is_empty() {
                take_todo_done();
                println!("{}", tc(DIM, &t("  └─ 待办清单已清空", "  └─ Todo list cleared")));
                draw_menu();
                return;
            }
            let done = list.iter().filter(|(_, st)| st == "completed").count();
            for (i, (content, status)) in list.iter().enumerate() {
                let (color, mark) = match status.as_str() {
                    "completed" => (GREEN, "✓"),
                    "in_progress" => (YELLOW, "▶"),
                    _ => (DIM, "○"),
                };
                println!("{}{} {}. {}", tc(DIM, "  ├─ "), tc(color, mark), i + 1, content);
            }
            self.print_todo_done();
            println!("{}", tc(DIM, &t(&format!("  └─ 完成 {}/{}", done, list.len()), &format!("  └─ Done {}/{}", done, list.len()))));
            draw_menu();
            return;
        }
        let code_re = Regex::new(r"^\[exit (-?\d+)\]").unwrap();
        if let Some(c) = code_re.captures(s) {
            let code: i32 = c[1].parse().unwrap_or(0);
            let color = if code == 0 { GREEN } else { RED };
            let mark = if code == 0 { "✓" } else { "✗" };
            println!("{}{}", tc(DIM, "  └─ "), tc(color, &format!("{} exit {}", mark, code)));
        } else if s.starts_with('✓') {
            println!("{}{}", tc(DIM, "  └─ "), tc(GREEN, &t("✓ 完成", "✓ done")));
        } else if s.starts_with("错误") {
            let first = s.lines().next().unwrap_or("");
            let short: String = first.chars().take(90).collect();
            println!("{}{}", tc(DIM, "  └─ "), tc(RED, &format!("✗ {}", short)));
        } else {
            println!("  {}✓ {}", tc(DIM, "└─ "), t("完成", "done"));
        }
    }
    fn interrupt(&mut self) {
        self.stop_sp();
        self.collapse_think();
        self.clear_bar();
        println!("{}", tc(YELLOW, &t("  ⚡ ^C 已中断本轮", "  ⚡ ^C Interrupted")));
    }
    fn done(&mut self) {
        self.stop_sp();
        self.collapse_think();
        self.clear_bar();
    }
}

// ---------- agent 循环 ----------
/// 空响应归因：finish_reason=length 时多半是 max_tokens 被思考占满
fn empty_hint(finish: Option<&str>, max_tokens: i64) -> String {
    if finish == Some("length") {
        t(
            &format!(
                "已用完 max_tokens={}（思考可能占满预算）。用 /settings max_tokens 调大，或换一个非推理模型",
                max_tokens
            ),
            &format!(
                "max_tokens={} exhausted (reasoning may have used it all). Raise it via /settings max_tokens, or switch to a non-reasoning model",
                max_tokens
            ),
        )
    } else {
        t(
            "网关返回了空内容（既无正文也无工具调用），可重试或提示它继续",
            "gateway returned empty content (no text, no tool calls); retry or ask it to continue",
        )
    }
}

fn run_agent(messages: &mut Vec<Value>, cfg: &Config, ui: &mut Ui) -> Option<String> {
    let res = run_agent_inner(messages, cfg, ui);
    ui.done();
    res
}

fn run_agent_inner(messages: &mut Vec<Value>, cfg: &Config, ui: &mut Ui) -> Option<String> {
    let mut empty_rounds = 0usize;
    loop {
        auto_compact(messages);
        ui.round();
        let res = chat(cfg, messages, ui);
        let (text, calls, finish) = match res {
            Ok(ok) => (ok.text, ok.calls, ok.finish),
            Err(ChatErr::Interrupted) => {
                ui.interrupt();
                return None;
            }
            Err(ChatErr::Other(msg)) => {
                println!("  {}", tc(RED, &t(&format!("✗ 请求失败: {}", msg), &format!("✗ Request failed: {}", msg))));
                return None;
            }
        };
        // 模型只回了思考或空内容：不静默结束本轮，重试两次后明确报错
        if text.is_none() && calls.is_none() {
            empty_rounds += 1;
            ui.stop_sp();
            ui.collapse_think();
            if empty_rounds <= 2 {
                println!(
                    "{}",
                    tc(
                        YELLOW,
                        &t(
                            &format!("  ⚠ 模型返回空响应，自动重试 {}/2…", empty_rounds),
                            &format!("  ⚠ Empty model response, retrying {}/2…", empty_rounds)
                        )
                    )
                );
                continue;
            }
            let why = empty_hint(finish.as_deref(), cfg.max_tokens);
            println!(
                "{}",
                tc(
                    RED,
                    &t(
                        &format!("  ✗ 本轮没有产出：{}", why),
                        &format!("  ✗ No output this turn: {}", why)
                    )
                )
            );
            return None;
        }
        empty_rounds = 0;
        let mut msg = json!({"role": "assistant", "content": text.clone().unwrap_or_default()});
        if let Some(calls) = calls {
            msg["tool_calls"] = Value::Array(calls.clone());
            messages.push(msg);
            for c in &calls {
                if interrupted() {
                    ui.interrupt();
                    return None;
                }
                let name = c["function"]["name"].as_str().unwrap_or("");
                let raw = c["function"]["arguments"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("{}");
                ui.tool_call(name, raw);
                let result = match serde_json::from_str::<Value>(raw) {
                    Err(e) => format!("参数或执行错误: {}", e),
                    Ok(args) => match dispatch(name, &args) {
                        Ok(r) => r,
                        Err(ToolErr::Interrupted) => {
                            ui.interrupt();
                            return None;
                        }
                        Err(ToolErr::Msg(e)) => format!("参数或执行错误: {}", e),
                    },
                };
                ui.tool_result(name, &result);
                if name != "todo" {
                    note_tool_work(name, raw, &summarize_result(name, &result));
                }
                let call_id = c["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| {
                        let t = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map(|d| d.as_secs_f64())
                            .unwrap_or(0.0);
                        format!("call_{}", t)
                    });
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": call_id,
                    "content": headtail(&result, 4000),
                }));
            }
            continue;
        }
        messages.push(msg);
        return text;
    }
}

fn do_turn(cfg: &Config, messages: &mut Vec<Value>) -> Option<String> {
    clear_interrupt();
    // 语言切掉后同步刷新系统提示词（保持 messages[0] 与当前 lang 一致）
    if let Some(first) = messages.first_mut() {
        if first["role"] == "system" {
            first["content"] = json!(system_prompt());
        }
    }
    menu_init(cfg);
    update_ctx_usage(messages);
    let mut ui = Ui::new(cfg.show_thinking);
    let out = run_agent(messages, cfg, &mut ui);
    if ui.text_on {
        println!();
    }
    update_ctx_usage(messages);
    out
}

// ---------- 命令 ----------
fn save_session(messages: &[Value]) {
    let _ = fs::create_dir_all(sessions_dir());
    if let Ok(s) = serde_json::to_string(&messages) {
        let _ = fs::write(sessions_dir().join("current.json"), s);
    }
}

// ---------- 会话管理 ----------
fn user_turns(messages: &[Value]) -> usize {
    messages.iter().filter(|m| m["role"] == "user").count()
}

fn session_preview(messages: &[Value]) -> String {
    let s = messages
        .iter()
        .find(|m| m["role"] == "user")
        .and_then(|m| m["content"].as_str())
        .unwrap_or("")
        .replace('\n', " ");
    let n = s.chars().count();
    let mut c: String = s.chars().take(36).collect();
    if n > 36 {
        c.push('…');
    }
    c
}

fn unique_session_path() -> PathBuf {
    let dir = sessions_dir();
    let _ = fs::create_dir_all(&dir);
    let base = format!("s-{}", now_fmt("%Y%m%d-%H%M%S"));
    let mut p = dir.join(format!("{}.json", base));
    let mut i = 1;
    while p.exists() {
        p = dir.join(format!("{}-{}.json", base, i));
        i += 1;
    }
    p
}

/// 把有内容的对话存成归档会话文件；空对话返回 None
fn archive_messages(messages: &[Value]) -> Option<PathBuf> {
    if user_turns(messages) == 0 {
        return None;
    }
    let p = unique_session_path();
    let s = serde_json::to_string(messages).ok()?;
    fs::write(&p, s).ok()?;
    Some(p)
}

/// 新会话开始前把 current.json 里上一段已结束的会话转存为归档
fn archive_stale_current() {
    let cur = sessions_dir().join("current.json");
    let Ok(txt) = fs::read_to_string(&cur) else { return };
    let Ok(v) = serde_json::from_str::<Vec<Value>>(&txt) else { return };
    if archive_messages(&v).is_some() {
        let _ = fs::remove_file(&cur);
    }
}

struct SessionRow {
    path: PathBuf,
    name: String,
    turns: usize,
    preview: String,
    time: String,
    current: bool,
}

fn fmt_epoch(t: u64, fmt: &str) -> String {
    #[cfg(unix)]
    {
        unsafe {
            let tt = t as libc::time_t;
            let mut tm: libc::tm = std::mem::zeroed();
            libc::localtime_r(&tt, &mut tm);
            let cfmt = std::ffi::CString::new(fmt).unwrap_or_default();
            let mut buf = [0u8; 64];
            let n = libc::strftime(
                buf.as_mut_ptr() as *mut libc::c_char,
                buf.len(),
                cfmt.as_ptr(),
                &tm,
            );
            String::from_utf8_lossy(&buf[..n]).to_string()
        }
    }
    #[cfg(not(unix))]
    {
        utc_fmt(t as i64, fmt)
    }
}

fn list_sessions() -> Vec<SessionRow> {
    let dir = sessions_dir();
    let mut rows = Vec::new();
    let cur = dir.join("current.json");
    if let Ok(txt) = fs::read_to_string(&cur) {
        if let Ok(v) = serde_json::from_str::<Vec<Value>>(&txt) {
            if user_turns(&v) > 0 {
                rows.push(SessionRow {
                    path: cur,
                    name: t("当前", "current"),
                    turns: user_turns(&v),
                    preview: session_preview(&v),
                    time: String::new(),
                    current: true,
                });
            }
        }
    }
    let mut files: Vec<(u64, PathBuf)> = fs::read_dir(&dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let p = e.path();
                    let fname = p.file_name()?.to_str()?.to_string();
                    if !fname.ends_with(".json") || fname == "current.json" {
                        return None;
                    }
                    let mt = e
                        .metadata()
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    Some((mt, p))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (mt, p) in files {
        let Ok(txt) = fs::read_to_string(&p) else { continue };
        let Ok(v) = serde_json::from_str::<Vec<Value>>(&txt) else { continue };
        if user_turns(&v) == 0 {
            continue;
        }
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .trim_start_matches("s-")
            .to_string();
        rows.push(SessionRow {
            path: p,
            name: stem,
            turns: user_turns(&v),
            preview: session_preview(&v),
            time: fmt_epoch(mt, "%m-%d %H:%M"),
            current: false,
        });
    }
    rows
}

/// 交互式会话管理：↑↓ 移动，Enter 打开会话，d 删除归档会话，Esc 取消。
fn pick_session(messages: &mut Vec<Value>) -> bool {
    let mut rows = list_sessions();
    if rows.is_empty() {
        println!("{}", tc(DIM, &t("还没有可管理的会话", "No sessions yet")));
        return false;
    }
    let mut out = std::io::stdout();
    let _alt = match AltScreen::enter() {
        Ok(g) => g,
        Err(e) => {
            println!(
                "{}",
                tc(RED, &t(&format!("无法进入交互模式: {}", e), &format!("Cannot enter interactive mode: {}", e)))
            );
            return false;
        }
    };
    let mut sel = 0usize;
    let mut msg: Option<String> = None;
    let mut chosen: Option<PathBuf> = None;
    loop {
        let (cols, term_rows) = crossterm::terminal::size().unwrap_or((80, 24));
        let height = (term_rows as usize).saturating_sub(4).max(1);
        if sel >= rows.len() {
            sel = rows.len().saturating_sub(1);
        }
        let start = if sel >= height { sel + 1 - height } else { 0 };
        let _ = queue!(out, cursor::MoveTo(0, 0), Clear(ClearType::All));
        let _ = queue!(
            out,
            Print(tc(
                CYAN,
                &t(
                    "会话管理 · ↑↓ 移动 · Enter 打开 · d 删除归档 · Esc 取消",
                    "Sessions · ↑↓ move · Enter open · d delete archive · Esc cancel"
                )
            ))
        );
        let namew = rows.iter().map(|r| wlen(&r.name)).max().unwrap_or(6).min(20);
        for (pos, idx) in (0..rows.len()).skip(start).take(height).enumerate() {
            let r = &rows[idx];
            let marker = if r.current { "●" } else { "○" };
            let line = format!(
                "{} {}  {} 轮  {}  {}",
                marker,
                pad(&r.name, namew),
                r.turns,
                r.time,
                r.preview
            );
            let line: String = line.chars().take(cols.saturating_sub(1) as usize).collect();
            let y = (pos + 2) as u16;
            let _ = queue!(out, cursor::MoveTo(0, y), Clear(ClearType::CurrentLine));
            if idx == sel {
                let _ = queue!(out, SetAttribute(Attribute::Reverse), Print(format!(" {}", line)), SetAttribute(Attribute::Reset));
            } else {
                let _ = queue!(out, Print(format!(" {}", line)));
            }
        }
        let footer = match &msg {
            Some(m) => m.clone(),
            None => t(
                &format!("会话目录 ~/.local/share/si/sessions · 共 {} 个", rows.len()),
                &format!("Sessions dir ~/.local/share/si/sessions · {} total", rows.len()),
            ),
        };
        let _ = queue!(
            out,
            cursor::MoveTo(0, term_rows.saturating_sub(1)),
            Clear(ClearType::CurrentLine),
            cursor::Hide,
            Print(tc(DIM, &footer))
        );
        let _ = out.flush();
        match event::read() {
            Ok(Event::Key(k)) if k.kind == KeyEventKind::Press || k.kind == KeyEventKind::Repeat => {
                match k.code {
                    KeyCode::Esc => break,
                    KeyCode::Up => {
                        sel = if sel == 0 { rows.len() - 1 } else { sel - 1 };
                        msg = None;
                    }
                    KeyCode::Down => {
                        sel = (sel + 1) % rows.len();
                        msg = None;
                    }
                    KeyCode::Enter => {
                        chosen = Some(rows[sel].path.clone());
                        break;
                    }
                    KeyCode::Char('d') if !rows[sel].current => {
                        match fs::remove_file(&rows[sel].path) {
                            Ok(_) => {
                                msg = Some(t("已删除该会话", "Session deleted"));
                                rows = list_sessions();
                                if rows.is_empty() {
                                    break;
                                }
                            }
                            Err(e) => msg = Some(e.to_string()),
                        }
                    }
                    KeyCode::Delete if !rows[sel].current => {
                        match fs::remove_file(&rows[sel].path) {
                            Ok(_) => {
                                msg = Some(t("已删除该会话", "Session deleted"));
                                rows = list_sessions();
                                if rows.is_empty() {
                                    break;
                                }
                            }
                            Err(e) => msg = Some(e.to_string()),
                        }
                    }
                    KeyCode::Char('d') => {
                        msg = Some(t("当前会话不能删除，可用 /new 结束它", "Active session cannot be deleted; use /new to end it"));
                    }
                    KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break,
                    _ => {}
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = queue!(out, cursor::Show);
    drop(_alt);
    if let Some(path) = chosen {
        if path == sessions_dir().join("current.json") {
            return false;
        }
        let loaded = fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok());
        return match loaded {
            Some(v) => {
                let _ = archive_messages(messages);
                let cur = sessions_dir().join("current.json");
                if fs::rename(&path, &cur).is_err() {
                    save_session(&v);
                    let _ = fs::remove_file(&path);
                }
                let turns = user_turns(&v);
                *messages = v;
                todos().lock().unwrap().clear();
                update_ctx_usage(messages);
                println!(
                    "{}",
                    tc(
                        GREEN,
                        &t(
                            &format!("已切换到会话（{} 轮）", turns),
                            &format!("Switched session ({} turns)", turns)
                        )
                    )
                );
                true
            }
            None => {
                println!("{}", tc(RED, &t("读取会话失败", "Failed to read session")));
                false
            }
        };
    }
    false
}

fn model_cache() -> &'static Mutex<Vec<String>> {
    static CACHE: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn update_model_cache(models: &[Value]) {
    *model_cache().lock().unwrap() = models
        .iter()
        .filter_map(|m| m["id"].as_str().map(|s| s.to_string()))
        .collect();
}

struct ModelRow {
    id: String,
    name: String,
    bits: String,
}

fn model_rows(models: &[Value]) -> Vec<ModelRow> {
    models
        .iter()
        .map(|m| {
            let ctx = m["context_length"]
                .as_i64()
                .or_else(|| m["context_window"].as_i64());
            let mut bits: Vec<String> = Vec::new();
            if let Some(c) = ctx {
                bits.push(format!("{}k", c / 1000));
            }
            if truthy(&m["reasoning"]) {
                bits.push("think".into());
            }
            ModelRow {
                id: m["id"].as_str().unwrap_or("").to_string(),
                name: m["display_name"].as_str().unwrap_or("").to_string(),
                bits: bits.join(" · "),
            }
        })
        .collect()
}

fn cmd_models(cfg: &Config, kw: &str) {
    let models = match list_models(cfg) {
        Ok(m) => m,
        Err(e) => {
            println!("{}", tc(RED, &t(&format!("获取模型列表失败: {}", e), &format!("Failed to list models: {}", e))));
            return;
        }
    };
    update_model_cache(&models);
    apply_ctx_limit(&models, &cfg.model);
    let kw = kw.to_lowercase();
    let mut rows: Vec<(String, String, String)> = Vec::new();
    for m in &models {
        let mid = m["id"].as_str().unwrap_or("").to_string();
        if !kw.is_empty() && !mid.to_lowercase().contains(&kw) {
            continue;
        }
        let ctx = m["context_length"]
            .as_i64()
            .or_else(|| m["context_window"].as_i64());
        let mut bits: Vec<String> = Vec::new();
        if let Some(c) = ctx {
            bits.push(format!("{}k", c / 1000));
        }
        if truthy(&m["reasoning"]) {
            bits.push("think".into());
        }
        rows.push((
            mid,
            m["display_name"].as_str().unwrap_or("").to_string(),
            bits.join(" · "),
        ));
    }
    let w = rows.iter().map(|r| wlen(&r.0)).max().unwrap_or(0);
    for (mid, name, bits) in &rows {
        let mark = if mid == &cfg.model {
            tc(GREEN, "●")
        } else {
            tc(DIM, "○")
        };
        let mut info = tc(DIM, name);
        if !bits.is_empty() {
            info.push_str(&tc(DIM, &format!(" · {}", bits)));
        }
        println!("  {} {}  {}", mark, pad(mid, w), info);
    }
    println!(
        "{}",
        tc(
            DIM,
            &t(
                &format!("共 {}/{} 个 · ● 当前模型 · /model <id> 切换", rows.len(), models.len()),
                &format!("Total {}/{} · ● current · /model <id> to switch", rows.len(), models.len()),
            )
        )
    );
}

fn cmd_search(q: &str, count: i64) {
    let res = bing_search(q, count);
    if let Some(err) = res.first().and_then(|r| r["error"].as_str()) {
        println!("{}", tc(RED, err));
        return;
    }
    for (i, r) in res.iter().enumerate() {
        let title = r["title"].as_str().unwrap_or("");
        let url = r["url"].as_str().unwrap_or("");
        let snip = r["snippet"].as_str().unwrap_or("");
        println!(
            "  {} {}",
            tc(GREEN, &format!("{:>2}", i + 1)),
            tc(CYAN, title)
        );
        println!("      {}", tc(DIM, url));
        if !snip.is_empty() {
            let s: String = snip.chars().take(110).collect();
            println!("      {}", s);
        }
    }
}

fn cmd_jobs() {
    let rows: Vec<(TaskMeta, String, Option<i32>)> = list_tasks()
        .into_iter()
        .map(|(m, st, c)| {
            let disp = match st.as_str() {
                "运行中" => t("运行中", "running"),
                "完成" => t("完成", "done"),
                _ => t("已退出(异常终止)", "exited (aborted)"),
            };
            (m, disp, c)
        })
        .collect();
    if rows.is_empty() {
        println!("{}", tc(DIM, &t("没有后台任务", "No background tasks")));
        return;
    }
    let wid = rows.iter().map(|(m, _, _)| wlen(&m.id)).max().unwrap_or(0);
    let wst = rows.iter().map(|(_, st, _)| wlen(st)).max().unwrap_or(0);
    for (meta, st, code) in rows {
        let color = if st == t("运行中", "running") {
            YELLOW
        } else if st == t("完成", "done") {
            DIM
        } else {
            RED
        };
        let extra = code.map(|c| format!(" exit={}", c)).unwrap_or_default();
        println!(
            "  {}  {}  pid={:<7} {}{}",
            tc(color, &pad(&st, wst)),
            tc(DIM, &pad(&meta.id, wid)),
            meta.pid,
            meta.cmd.chars().take(56).collect::<String>(),
            tc(DIM, &extra)
        );
    }
}

fn cmd_logs(tid: &str, n: usize) {
    let log = tasks_dir().join(format!("{}.log", tid));
    if !log.exists() {
        println!("{}", tc(RED, &t(&format!("日志不存在: {}", log.to_string_lossy()), &format!("Log not found: {}", log.to_string_lossy()))));
        return;
    }
    let bytes = fs::read(&log).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(n);
    let out = lines[start..].join("\n");
    println!("{}", if out.is_empty() { t("(空)", "(empty)") } else { out });
}

#[cfg(unix)]
fn kill_task(pid: u32) -> Result<(), String> {
    let rc = unsafe { libc::kill(-(pid as i32), libc::SIGTERM) };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::ESRCH) => Err(t("进程已不存在", "Process no longer exists")),
        Some(libc::EPERM) => Err(t("无权限停止该进程", "Permission denied")),
        _ => Err(t(&format!("发送 SIGTERM 失败: {}", err), &format!("Failed to send SIGTERM: {}", err))),
    }
}

#[cfg(not(unix))]
fn kill_task(pid: u32) -> Result<(), String> {
    let out = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .output();
    match out {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => {
            let msg = String::from_utf8_lossy(&o.stderr).trim().to_string();
            if msg.is_empty() {
                Err(t("停止任务失败", "Failed to stop task"))
            } else {
                Err(format!("taskkill: {}", msg))
            }
        }
        Err(e) => Err(t(&format!("停止任务失败: {}", e), &format!("Failed to stop task: {}", e))),
    }
}

fn cmd_kill(tid: &str) {
    let Some((meta, _, _)) = find_task(tid) else {
        println!("{}", tc(RED, &t("找不到该任务", "Task not found")));
        return;
    };
    match kill_task(meta.pid) {
        Ok(()) => println!(
            "{}",
            tc(
                GREEN,
                &t(
                    &format!("已停止任务 {} (pid {})", meta.id, meta.pid),
                    &format!("Stopped task {} (pid {})", meta.id, meta.pid),
                )
            )
        ),
        Err(e) => println!("{}", tc(RED, &e)),
    }
}

const SLASH_COMMANDS: &[&str] = &[
    "/help", "/models", "/model", "/settings", "/update", "/search", "/think", "/jobs", "/logs",
    "/kill", "/clear", "/resume", "/sessions", "/new", "/exit", "/quit", "/q",
];

struct SiHelper;

impl Completer for SiHelper {
    type Candidate = Pair;

    fn complete(&self, line: &str, pos: usize, _ctx: &Context<'_>) -> rustyline::Result<(usize, Vec<Pair>)> {
        let before = &line[..pos.min(line.len())];
        if !before.starts_with('/') {
            return Ok((0, Vec::new()));
        }
        let word_start = before
            .rfind(char::is_whitespace)
            .map(|i| i + 1)
            .unwrap_or(0);
        let prefix = &before[word_start..];
        let mut out: Vec<Pair> = Vec::new();
        if word_start == 0 {
            for c in SLASH_COMMANDS {
                if c.starts_with(prefix) {
                    out.push(Pair {
                        display: c.to_string(),
                        replacement: c.to_string(),
                    });
                }
            }
        } else {
            let cmd = before.split_whitespace().next().unwrap_or("");
            let candidates: Vec<String> = match cmd {
                "/think" => vec!["on".into(), "off".into()],
                "/settings" => SETTING_KEYS.iter().map(|s| s.to_string()).collect(),
                "/model" => model_cache().lock().unwrap().clone(),
                "/logs" => list_tasks().into_iter().map(|(m, _, _)| m.id).collect(),
                _ => Vec::new(),
            };
            for c in candidates {
                if c.starts_with(prefix) {
                    out.push(Pair {
                        display: c.clone(),
                        replacement: c,
                    });
                }
            }
        }
        Ok((word_start, out))
    }
}

impl Validator for SiHelper {}
impl Highlighter for SiHelper {}
impl Hinter for SiHelper {
    type Hint = String;
}
impl Helper for SiHelper {}

struct AltScreen;

impl AltScreen {
    fn enter() -> std::io::Result<Self> {
        enable_raw_mode()?;
        execute!(std::io::stdout(), EnterAlternateScreen, cursor::Hide)?;
        Ok(AltScreen)
    }
}

impl Drop for AltScreen {
    fn drop(&mut self) {
        let _ = execute!(std::io::stdout(), cursor::Show, LeaveAlternateScreen);
        let _ = disable_raw_mode();
    }
}

fn model_matches(r: &ModelRow, terms: &[String]) -> bool {
    let hay = format!("{} {} {}", r.id, r.name, r.bits).to_lowercase();
    terms.iter().all(|t| hay.contains(t))
}

fn pick_model(cfg: &mut Config) -> bool {
    let models = match list_models(cfg) {
        Ok(m) => m,
        Err(e) => {
            println!("{}", tc(RED, &t(&format!("获取模型列表失败: {}", e), &format!("Failed to list models: {}", e))));
            return false;
        }
    };
    update_model_cache(&models);
    apply_ctx_limit(&models, &cfg.model);
    let rows = model_rows(&models);
    if rows.is_empty() {
    println!("{}", tc(DIM, &t("网关没有可用模型", "No models available on gateway")));
    return false;
    }
    let mut out = std::io::stdout();
    let _alt = match AltScreen::enter() {
        Ok(g) => g,
        Err(e) => {
            println!("{}", tc(RED, &t(&format!("无法进入交互模式: {}", e), &format!("Cannot enter interactive mode: {}", e))));
            return false;
        }
    };
    let idw = rows.iter().map(|r| wlen(&r.id)).max().unwrap_or(0).min(40);
    let mut query = String::new();
    let mut sel = rows.iter().position(|r| r.id == cfg.model).unwrap_or(0);
    let mut result: Option<String> = None;
    loop {
        let terms: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(|s| s.to_string())
            .collect();
        let filtered: Vec<usize> = (0..rows.len())
            .filter(|&i| model_matches(&rows[i], &terms))
            .collect();
        if sel >= filtered.len() {
            sel = filtered.len().saturating_sub(1);
        }
        let (cols, term_rows) = crossterm::terminal::size().unwrap_or((80, 24));
        let height = (term_rows as usize).saturating_sub(5).max(1);
        let start = if sel >= height { sel + 1 - height } else { 0 };
        let _ = queue!(out, cursor::MoveTo(0, 0), Clear(ClearType::All));
        let _ = queue!(
            out,
            Print(tc(CYAN, &t("选择模型 · 输入搜索 · ↑↓ 移动 · Enter 确认 · Esc 取消", "Select model · type to search · ↑↓ move · Enter confirm · Esc cancel")))
        );
        let _ = queue!(
            out,
            cursor::MoveTo(0, 1),
            Clear(ClearType::CurrentLine),
            Print(t(&format!("搜索 ❯ {}", query), &format!("Search ❯ {}", query)))
        );
        let mut y = 2u16;
        if filtered.is_empty() {
            let _ = queue!(
                out,
                cursor::MoveTo(0, y),
                Clear(ClearType::CurrentLine),
                Print(tc(DIM, &t("  (无匹配模型)", "  (no matching models)")))
            );
            y += 1;
        }
        for (pos, &idx) in filtered.iter().enumerate().skip(start).take(height) {
            let r = &rows[idx];
            let marker = if r.id == cfg.model { "●" } else { "○" };
            let mut line = format!("{} {}  {}", marker, pad(&r.id, idw), r.name);
            if !r.bits.is_empty() {
                line.push_str(" · ");
                line.push_str(&r.bits);
            }
            let line: String = line.chars().take(cols.saturating_sub(1) as usize).collect();
            let _ = queue!(out, cursor::MoveTo(0, y), Clear(ClearType::CurrentLine));
            if pos == sel {
                let _ = queue!(out, SetAttribute(Attribute::Reverse), Print(format!(" {}", line)), SetAttribute(Attribute::Reset));
            } else {
                let _ = queue!(out, Print(format!(" {}", line)));
            }
            y += 1;
        }
        let _ = queue!(
            out,
            cursor::MoveTo(0, term_rows.saturating_sub(1)),
            Clear(ClearType::CurrentLine),
            Print(tc(
                DIM,
                &t(
                    &format!("{}/{} 个 · 当前 {}", filtered.len(), rows.len(), cfg.model),
                    &format!("{}/{} · current {}", filtered.len(), rows.len(), cfg.model),
                )
            ))
        );
        let _ = out.flush();
        match event::read() {
            Ok(Event::Key(k)) if k.kind == KeyEventKind::Press || k.kind == KeyEventKind::Repeat => {
                match k.code {
                    KeyCode::Esc => break,
                    KeyCode::Enter => {
                        if let Some(&i) = filtered.get(sel) {
                            result = Some(rows[i].id.clone());
                        }
                        break;
                    }
                    KeyCode::Up => {
                        if !filtered.is_empty() {
                            sel = if sel == 0 { filtered.len() - 1 } else { sel - 1 };
                        }
                    }
                    KeyCode::Down => {
                        if !filtered.is_empty() {
                            sel = (sel + 1) % filtered.len();
                        }
                    }
                    KeyCode::Backspace => {
                        query.pop();
                        sel = 0;
                    }
                    KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                        query.clear();
                        sel = 0;
                    }
                    KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break,
                    KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                        query.push(c);
                        sel = 0;
                    }
                    _ => {}
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    drop(_alt);
    if let Some(id) = result {
        cfg.model = id.clone();
        save_cfg(cfg);
        apply_ctx_limit(&models, &id);
        menu_init(cfg);
        draw_menu();
        println!("{}", tc(GREEN, &t(&format!("模型已切换并保存: {}", id), &format!("Model switched and saved: {}", id))));
        return true;
    }
    false
}

// ---------- 设置 ----------
const SETTING_KEYS: &[&str] = &[
    "lang",
    "show_thinking",
    "model",
    "max_tokens",
    "base_url",
    "api_key",
    "gateway_port",
    "onebot_api",
    "onebot_token",
    "qq_app_id",
    "qq_app_secret",
];

fn setting_value(cfg: &Config, key: &str) -> String {
    match key {
        "lang" => cfg.lang.clone(),
        "show_thinking" => if cfg.show_thinking { "on".into() } else { "off".into() },
        "model" => cfg.model.clone(),
        "max_tokens" => cfg.max_tokens.to_string(),
        "base_url" => cfg.base_url.clone(),
        "api_key" => if cfg.api_key.is_empty() { "(none)".into() } else { "***".into() },
        "gateway_port" => cfg.gateway_port.to_string(),
        "onebot_api" => if cfg.onebot_api.is_empty() { "(none)".into() } else { cfg.onebot_api.clone() },
        "onebot_token" => if cfg.onebot_token.is_empty() { "(none)".into() } else { "***".into() },
        "qq_app_id" => if cfg.qq_app_id.is_empty() { "(none)".into() } else { cfg.qq_app_id.clone() },
        "qq_app_secret" => if cfg.qq_app_secret.is_empty() { "(none)".into() } else { "***".into() },
        _ => String::new(),
    }
}

fn apply_setting(cfg: &mut Config, key: &str, val: &str) -> Result<String, String> {
    match key {
        "lang" => {
            let v = val.to_lowercase();
            if v != "zh" && v != "en" {
                return Err(t("语言只能是 zh 或 en", "lang must be zh or en"));
            }
            cfg.lang = v.clone();
            set_lang(&v);
        }
        "show_thinking" => match val.to_lowercase().as_str() {
            "on" | "true" | "1" => cfg.show_thinking = true,
            "off" | "false" | "0" => cfg.show_thinking = false,
            _ => return Err(t("show_thinking 只能是 on 或 off", "show_thinking must be on or off")),
        },
        "model" => {
            cfg.model = val.to_string();
            menu_init(cfg);
        }
        "max_tokens" => {
            let n: i64 = val
                .parse()
                .map_err(|_| t("max_tokens 必须是正整数", "max_tokens must be a positive integer"))?;
            if n <= 0 {
                return Err(t("max_tokens 必须是正整数", "max_tokens must be a positive integer"));
            }
            cfg.max_tokens = n;
        }
        "base_url" => {
            cfg.base_url = val.to_string();
            menu_init(cfg);
        }
        "api_key" => cfg.api_key = val.to_string(),
        "gateway_port" => {
            let n: u16 = val
                .parse()
                .map_err(|_| t("gateway_port 必须是 1-65535 的端口", "gateway_port must be a port 1-65535"))?;
            if n == 0 {
                return Err(t("gateway_port 必须是 1-65535 的端口", "gateway_port must be a port 1-65535"));
            }
            cfg.gateway_port = n;
        }
        "onebot_api" => {
            cfg.onebot_api = if val == "-" || val.eq_ignore_ascii_case("none") {
                String::new()
            } else {
                val.to_string()
            };
        }
        "onebot_token" => {
            cfg.onebot_token = if val == "-" || val.eq_ignore_ascii_case("none") {
                String::new()
            } else {
                val.to_string()
            };
        }
        "qq_app_id" => {
            cfg.qq_app_id = if val == "-" || val.eq_ignore_ascii_case("none") {
                String::new()
            } else {
                val.to_string()
            };
        }
        "qq_app_secret" => {
            cfg.qq_app_secret = if val == "-" || val.eq_ignore_ascii_case("none") {
                String::new()
            } else {
                val.to_string()
            };
        }
        _ => {
            return Err(t(
                &format!("未知设置项: {}（可选: {}）", key, SETTING_KEYS.join(", ")),
                &format!("Unknown setting: {} (valid: {})", key, SETTING_KEYS.join(", ")),
            ))
        }
    }
    save_cfg(cfg);
    draw_menu();
    Ok(t(
        &format!("{} = {}（已保存）", key, setting_value(cfg, key)),
        &format!("{} = {} (saved)", key, setting_value(cfg, key)),
    ))
}

fn cmd_settings(cfg: &mut Config, rest: &str) {
    let mut parts = rest.splitn(2, |c: char| c.is_whitespace());
    let key = parts.next().unwrap_or("").trim();
    let val = parts.next().unwrap_or("").trim();
    if !key.is_empty() {
        if val.is_empty() {
            println!("{} = {}", key, setting_value(cfg, key));
        } else {
            match apply_setting(cfg, key, val) {
                Ok(msg) => println!("{}", tc(GREEN, &msg)),
                Err(e) => println!("{}", tc(RED, &e)),
            }
        }
        return;
    }
    if is_tty(FD_STDIN) {
        settings_screen(cfg);
        return;
    }
    for k in SETTING_KEYS {
        println!("  {} = {}", pad(k, 14), setting_value(cfg, k));
    }
}

/// 某设置项的可选值列表 (显示文本, 值)；值 "__edit__" 表示转到手动输入。
fn setting_choices(cfg: &Config, key: &str) -> Vec<(String, String)> {
    let cur = setting_value(cfg, key);
    match key {
        "lang" => vec![
            ("中文 (zh)".into(), "zh".into()),
            ("English (en)".into(), "en".into()),
        ],
        "show_thinking" => vec![("on".into(), "on".into()), ("off".into(), "off".into())],
        "max_tokens" => {
            let mut v: Vec<(String, String)> = ["2048", "4096", "8192", "16384", "32768", "65536"]
                .iter()
                .map(|s| (s.to_string(), s.to_string()))
                .collect();
            if !v.iter().any(|(_, val)| *val == cur) {
                v.push((cur.clone(), cur.clone()));
            }
            v.push((t("自定义…", "Custom…"), "__edit__".into()));
            v
        }
        "base_url" => vec![
            (format!("{} {}", cur, t("(当前)", "(current)")), cur.clone()),
            (t("自定义…", "Custom…"), "__edit__".into()),
        ],
        "api_key" => vec![
            (t("输入新值…", "Enter new key…"), "__edit__".into()),
            (t("清空 api_key", "Clear api_key"), String::new()),
        ],
        "gateway_port" => {
            let mut v: Vec<(String, String)> = ["8787", "8080", "3000", "5000", "8000"]
                .iter()
                .map(|s| (s.to_string(), s.to_string()))
                .collect();
            if !v.iter().any(|(_, val)| *val == cur) {
                v.push((cur.clone(), cur.clone()));
            }
            v.push((t("自定义…", "Custom…"), "__edit__".into()));
            v
        }
        "onebot_api" => vec![
            (
                format!("http://127.0.0.1:3000 {}", t("(OneBot v11)", "(OneBot v11)")),
                "http://127.0.0.1:3000".into(),
            ),
            (t("输入地址…", "Enter URL…"), "__edit__".into()),
            (t("清空 onebot_api（不回发 QQ）", "Clear onebot_api (no QQ reply)"), String::new()),
        ],
        "onebot_token" => vec![
            (t("输入 token…", "Enter token…"), "__edit__".into()),
            (t("清空 token", "Clear token"), String::new()),
        ],
        "qq_app_id" => vec![
            (t("输入 AppID…（q.qq.com 机器人）", "Enter AppID… (bot from q.qq.com)"), "__edit__".into()),
            (t("清空 AppID", "Clear AppID"), String::new()),
        ],
        "qq_app_secret" => vec![
            (t("输入 AppSecret…", "Enter AppSecret…"), "__edit__".into()),
            (t("清空 AppSecret", "Clear AppSecret"), String::new()),
        ],
        _ => vec![(cur.clone(), cur.clone())],
    }
}

/// 全屏交互式设置：上层选设置项，Enter 打开选项列表交互选择；Esc 返回/退出。
fn settings_screen(cfg: &mut Config) {
    let mut out = std::io::stdout();
    let _alt = match AltScreen::enter() {
        Ok(g) => g,
        Err(e) => {
            println!(
                "{}",
                tc(RED, &t(&format!("无法进入交互模式: {}", e), &format!("Cannot enter interactive mode: {}", e)))
            );
            return;
        }
    };
    let mut sel = 0usize;
    let mut editing: Option<String> = None;
    // (设置项索引, 选项索引, 选项列表)
    let mut chooser: Option<(usize, usize, Vec<(String, String)>)> = None;
    let mut msg: Option<String> = None;
    let mut open_model = false;
    loop {
        let (cols, term_rows) = crossterm::terminal::size().unwrap_or((80, 24));
        let _ = queue!(out, cursor::MoveTo(0, 0), Clear(ClearType::All));
        if let Some((ki, ci, opts)) = &chooser {
            let key = SETTING_KEYS[*ki];
            let _ = queue!(
                out,
                Print(tc(
                    CYAN,
                    &t(
                        &format!("设置 / {} · ↑↓ 选择 · Enter 确认 · Esc 返回", key),
                        &format!("Settings / {} · ↑↓ select · Enter confirm · Esc back", key),
                    )
                ))
            );
            let cur = setting_value(cfg, key);
            for (i, (label, val)) in opts.iter().enumerate() {
                let mark = if *val == cur && val != "__edit__" { "●" } else { " " };
                let line = format!(" {} {}", mark, label);
                let line: String = line.chars().take(cols.saturating_sub(1) as usize).collect();
                let _ = queue!(out, cursor::MoveTo(0, (i + 2) as u16), Clear(ClearType::CurrentLine));
                if i == *ci {
                    let _ = queue!(out, SetAttribute(Attribute::Reverse), Print(format!(" {}", line)), SetAttribute(Attribute::Reset));
                } else {
                    let _ = queue!(out, Print(format!(" {}", line)));
                }
            }
        } else {
            let _ = queue!(
                out,
                Print(tc(
                    CYAN,
                    &t("设置 · ↑↓ 移动 · Enter 选择 · Esc 退出", "Settings · ↑↓ move · Enter select · Esc exit")
                ))
            );
            for (i, k) in SETTING_KEYS.iter().enumerate() {
                let line = format!("{} = {}", pad(k, 14), setting_value(cfg, k));
                let line: String = line.chars().take(cols.saturating_sub(1) as usize).collect();
                let _ = queue!(out, cursor::MoveTo(0, (i + 2) as u16), Clear(ClearType::CurrentLine));
                if i == sel {
                    let _ = queue!(out, SetAttribute(Attribute::Reverse), Print(format!(" {}", line)), SetAttribute(Attribute::Reset));
                } else {
                    let _ = queue!(out, Print(format!(" {}", line)));
                }
            }
        }
        if let Some(buf) = &editing {
            let prompt = format!("{} {} = ", t("编辑", "Edit"), SETTING_KEYS[sel]);
            let col = (wlen(&prompt) + wlen(buf)).min(cols.saturating_sub(1) as usize) as u16;
            let _ = queue!(
                out,
                cursor::MoveTo(0, term_rows.saturating_sub(1)),
                Clear(ClearType::CurrentLine),
                cursor::Show,
                Print(format!("{}{}", prompt, buf)),
                cursor::MoveTo(col, term_rows.saturating_sub(1))
            );
        } else {
            let hint = match &msg {
                Some(m) => m.clone(),
                None => t(
                    "设置保存在 ~/.config/si/config.json · Enter 打开选项",
                    "Settings saved in ~/.config/si/config.json · Enter opens choices",
                ),
            };
            let _ = queue!(
                out,
                cursor::MoveTo(0, term_rows.saturating_sub(1)),
                Clear(ClearType::CurrentLine),
                cursor::Hide,
                Print(tc(DIM, &hint))
            );
        }
        let _ = out.flush();
        match event::read() {
            Ok(Event::Key(k)) if k.kind == KeyEventKind::Press || k.kind == KeyEventKind::Repeat => {
                if let Some(mut buf) = editing.take() {
                    match k.code {
                        KeyCode::Esc => {}
                        KeyCode::Enter => {
                            let v = buf.trim();
                            if !v.is_empty() {
                                msg = Some(match apply_setting(cfg, SETTING_KEYS[sel], v) {
                                    Ok(m) => m,
                                    Err(e) => e,
                                });
                            }
                        }
                        KeyCode::Backspace => {
                            buf.pop();
                            editing = Some(buf);
                        }
                        KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                            editing = Some(String::new());
                        }
                        KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                            buf.push(c);
                            editing = Some(buf);
                        }
                        _ => editing = Some(buf),
                    }
                    continue;
                }
                if let Some((ki, mut ci, opts)) = chooser.take() {
                    match k.code {
                        KeyCode::Esc => {}
                        KeyCode::Up => {
                            ci = if ci == 0 { opts.len() - 1 } else { ci - 1 };
                            chooser = Some((ki, ci, opts));
                        }
                        KeyCode::Down => {
                            ci = (ci + 1) % opts.len();
                            chooser = Some((ki, ci, opts));
                        }
                        KeyCode::Enter => {
                            let key = SETTING_KEYS[ki];
                            let val = opts[ci].1.clone();
                            if val == "__edit__" {
                                editing = Some(if key == "api_key" { String::new() } else { setting_value(cfg, key) });
                            } else {
                                msg = Some(match apply_setting(cfg, key, &val) {
                                    Ok(m) => m,
                                    Err(e) => e,
                                });
                            }
                        }
                        _ => chooser = Some((ki, ci, opts)),
                    }
                    continue;
                }
                msg = None;
                match k.code {
                    KeyCode::Esc => break,
                    KeyCode::Up => sel = if sel == 0 { SETTING_KEYS.len() - 1 } else { sel - 1 },
                    KeyCode::Down => sel = (sel + 1) % SETTING_KEYS.len(),
                    KeyCode::Enter => {
                        let key = SETTING_KEYS[sel];
                        if key == "model" {
                            open_model = true;
                            break;
                        }
                        let opts = setting_choices(cfg, key);
                        let cur = setting_value(cfg, key);
                        let ci = opts.iter().position(|(_, v)| *v == cur).unwrap_or(0);
                        chooser = Some((sel, ci, opts));
                    }
                    _ => {}
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = queue!(out, cursor::Show);
    drop(_alt);
    if open_model {
        pick_model(cfg);
    }
    draw_menu();
}

fn help_text() -> String {
    t(
        "命令：
  /help              本帮助
  /models [关键词]   列出 magpie 网关可用模型（可按关键词过滤）
  /model [id]        切换模型；不带参数打开带搜索的交互式选择列表（持久保存）
  /settings [项 值]  查看/修改设置（lang、model、base_url、api_key、max_tokens、show_thinking、gateway_port、qq_app_id、qq_app_secret、onebot_api、onebot_token）；不带参数打开交互式设置
  /search <关键词>   直接用 bing.com 搜索（不走模型）
  /think [on|off]    查看上一轮思考过程 / 开关实时显示（显示完自动收起）
  /jobs              后台任务列表
  /logs <id> [n]     查看后台任务日志末尾 n 行（默认 40）
  /kill <id>         停止后台任务
  /clear             清空当前对话
  /resume            恢复上次保存的会话
  /sessions          会话管理：交互式列出/切换/删除已保存会话
  /new               归档当前会话并开始新会话
  /update            检查新版本并自动更新（GitHub 镜像测速选最快）
  /exit              退出
其余输入会发给模型；单次执行可运行： si '问题'",
        "Commands:
  /help              This help
  /models [keyword]  List models on the magpie gateway (optional filter)
  /model [id]        Switch model; no args opens interactive searchable picker (persisted)
  /settings [k v]    Show/change settings (lang, model, base_url, api_key, max_tokens, show_thinking, gateway_port, qq_app_id, qq_app_secret, onebot_api, onebot_token); no args opens interactive settings
  /search <query>    Search bing.com directly (no model)
  /think [on|off]    Show last thinking trace / toggle live thinking display
  /jobs              List background tasks
  /logs <id> [n]     Show last n lines of a task log (default 40)
  /kill <id>         Stop a background task
  /clear             Clear current conversation
  /resume            Restore last saved session
  /sessions          Session manager: interactively list/switch/delete saved sessions
  /new               Archive current session and start a new one
  /update            Check for a new release and self-update (picks fastest GitHub mirror)
  /exit              Quit
Anything else goes to the model; one-shot: si 'question'",
    )
}

fn handle_slash(line: &str, cfg: &mut Config, messages: &mut Vec<Value>) -> bool {
    let mut parts = line.splitn(2, |c: char| c.is_whitespace());
    let cmd = parts.next().unwrap_or("").to_lowercase();
    let rest = parts.next().unwrap_or("").trim();
    match cmd.as_str() {
        "/exit" | "/quit" | "/q" => return true,
        "/help" => {
            let lines: Vec<String> = help_text().lines().map(|s| s.to_string()).collect();
            println!("{}", box_str(&lines, DIM));
        }
        "/models" => cmd_models(cfg, rest),
        "/settings" => cmd_settings(cfg, rest),
        "/update" => {
            if let Err(e) = update_self() {
                println!("{}", tc(RED, &e));
            }
        }
        "/model" => {
            if !rest.is_empty() {
                cfg.model = rest.to_string();
                save_cfg(cfg);
                menu_init(cfg);
                draw_menu();
                println!(
                    "{}",
                    tc(GREEN, &t(&format!("模型已切换并保存: {}", rest), &format!("Model switched and saved: {}", rest)))
                );
            } else if is_tty(FD_STDIN) {
                pick_model(cfg);
                draw_menu();
            } else {
                println!(
                    "{}",
                    t(
                        &format!("当前模型: {}（/model <id> 切换）", cfg.model),
                        &format!("Current model: {} (/model <id> to switch)", cfg.model)
                    )
                );
            }
        }
        "/search" => {
            if rest.is_empty() {
                println!("{}", t("用法: /search <关键词>", "usage: /search <keyword>"));
            } else {
                cmd_search(rest, 8);
            }
        }
        "/think" => match rest.to_lowercase().as_str() {
            "on" | "off" => {
                cfg.show_thinking = rest.eq_ignore_ascii_case("on");
                save_cfg(cfg);
                let state = if cfg.show_thinking {
                    t("开", "on")
                } else {
                    t("关", "off")
                };
                println!(
                    "{}",
                    tc(
                        GREEN,
                        &t(
                            &format!("思考过程实时显示: {}（显示完自动收起）", state),
                            &format!("Live thinking display: {} (auto-collapses when done)", state)
                        )
                    )
                );
            }
            _ => {
                let last = think_log().lock().unwrap().clone();
                if !last.is_empty() {
                    let txt = last.trim();
                    let shown = if char_len(txt) > 8000 {
                        let c: Vec<char> = txt.chars().collect();
                        format!(
                            "{}\n…[中间省略]…\n{}",
                            c[..4000].iter().collect::<String>(),
                            c[c.len() - 4000..].iter().collect::<String>()
                        )
                    } else {
                        txt.to_string()
                    };
                    println!("{}", tc(DIM, &shown));
                } else {
                    println!(
                        "{}",
                        tc(DIM, &t("暂无思考记录 · /think on|off 开关实时显示", "No thinking log · /think on|off toggles live display"))
                    );
                }
            }
        },
        "/jobs" => cmd_jobs(),
        "/logs" => {
            let p: Vec<&str> = rest.split_whitespace().collect();
            if p.is_empty() {
                println!("{}", t("用法: /logs <id> [行数]", "usage: /logs <id> [lines]"));
            } else {
                let n = p
                    .get(1)
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(40);
                cmd_logs(p[0], n);
            }
        }
        "/kill" => {
            if rest.is_empty() {
                println!("{}", t("用法: /kill <id>", "usage: /kill <id>"));
            } else {
                cmd_kill(rest);
            }
        }
        "/clear" => {
            messages.clear();
            messages.push(system_msg());
            todos().lock().unwrap().clear();
            update_ctx_usage(messages);
            draw_menu();
            println!("{}", tc(DIM, &t("已清空对话", "Conversation cleared")));
        }
        "/sessions" => {
            if is_tty(FD_STDIN) {
                pick_session(messages);
                draw_menu();
            } else {
                for r in list_sessions() {
                    println!(
                        "{} {}  {} 轮  {}  {}",
                        if r.current { "●" } else { "○" },
                        r.name,
                        r.turns,
                        r.time,
                        r.preview
                    );
                }
            }
        }
        "/new" => {
            let _ = archive_messages(messages);
            messages.clear();
            messages.push(system_msg());
            todos().lock().unwrap().clear();
            let _ = fs::remove_file(sessions_dir().join("current.json"));
            update_ctx_usage(messages);
            draw_menu();
            println!(
                "{}",
                tc(
                    DIM,
                    &t(
                        "已开始新会话（旧会话已存档，/sessions 可查看）",
                        "New session started (old one archived; see /sessions)"
                    )
                )
            );
        }
        "/resume" => {
            let cur = sessions_dir().join("current.json");
            let mut from_archive: Option<PathBuf> = None;
            let src = if cur.exists() {
                Some(cur.clone())
            } else {
                let newest = list_sessions().into_iter().find(|r| !r.current).map(|r| r.path);
                from_archive = newest.clone();
                newest
            };
            let loaded = src.and_then(|p| {
                fs::read_to_string(&p)
                    .ok()
                    .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok())
            });
            match loaded {
                Some(data) => {
                    let turns = user_turns(&data);
                    *messages = data;
                    save_session(messages);
                    if let Some(a) = from_archive {
                        let _ = fs::remove_file(a);
                    }
                    update_ctx_usage(messages);
                    println!(
                        "{}",
                        tc(
                            DIM,
                            &t(
                                &format!("已恢复上次会话（{} 轮）", turns),
                                &format!("Last session restored ({} turns)", turns)
                            )
                        )
                    );
                }
                None => println!("{}", tc(RED, &t("没有可恢复的会话", "No session to restore"))),
            }
        }
        _ => println!("{}", t("未知命令，/help 查看帮助", "Unknown command, run /help")),
    }
    false
}

// ---------- 自更新 ----------
const GITHUB_REPO: &str = "ArchiveKey/si-agent";
const SI_VERSION: &str = env!("CARGO_PKG_VERSION");

/// GitHub 加速镜像前缀；"" 表示直连 GitHub
fn gh_mirrors() -> Vec<(&'static str, &'static str)> {
    vec![
        ("github", ""),
        ("gh-proxy", "https://gh-proxy.com/"),
        ("ghfast", "https://ghfast.top/"),
        ("ghproxy.net", "https://ghproxy.net/"),
    ]
}

fn with_mirror(prefix: &str, url: &str) -> String {
    if prefix.is_empty() {
        url.to_string()
    } else {
        format!("{}{}", prefix, url)
    }
}

/// 当前平台对应的 release 资产名
fn platform_asset() -> &'static str {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "si-linux-x86_64"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "si-linux-aarch64"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "si-macos-x86_64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "si-macos-aarch64"
    } else if cfg!(all(windows, target_arch = "x86_64")) {
        "si-windows-x86_64.exe"
    } else {
        "si"
    }
}

/// 从 releases/latest 的 JSON 取 (tag, 当前平台资产下载 URL)
fn pick_asset(v: &Value) -> Option<(String, String)> {
    let tag = v["tag_name"].as_str()?.to_string();
    let assets = v["assets"].as_array()?;
    let want = platform_asset();
    let pick = assets
        .iter()
        .find(|a| a["name"].as_str() == Some(want))
        .or_else(|| assets.iter().find(|a| a["name"].as_str() == Some("si")))
        .or_else(|| assets.first())?;
    Some((tag, pick["browser_download_url"].as_str()?.to_string()))
}

fn fmt_bytes(n: u64) -> String {
    let f = n as f64;
    if f >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.2} GB", f / (1024.0 * 1024.0 * 1024.0))
    } else if f >= 1024.0 * 1024.0 {
        format!("{:.2} MB", f / (1024.0 * 1024.0))
    } else if f >= 1024.0 {
        format!("{:.1} KB", f / 1024.0)
    } else {
        format!("{} B", n)
    }
}

/// 平台对应的可执行文件魔数：ELF / Mach-O / PE
fn looks_like_executable(bytes: &[u8]) -> bool {
    if bytes.len() < 1024 {
        return false;
    }
    if cfg!(windows) {
        &bytes[..2] == b"MZ"
    } else {
        let m = &bytes[..4];
        m == b"\x7fELF"
            || m == b"\xcf\xfa\xed\xfe"
            || m == b"\xfe\xed\xfa\xcf"
            || m == b"\xca\xfe\xba\xbe"
    }
}

/// 单行刷新下载进度：百分比 + 进度条 + 已下载/总量 + 速度 + 剩余时间
fn draw_download_progress(done: u64, total: u64, secs: f64) {
    if !is_tty(FD_STDOUT) {
        return;
    }
    let speed = if secs > 0.0 { done as f64 / secs } else { 0.0 };
    let line = if total > 0 {
        let frac = (done as f64 / total as f64).clamp(0.0, 1.0);
        let filled = (frac * 20.0).round() as usize;
        let bar = format!("{}{}", "█".repeat(filled), "░".repeat(20 - filled));
        let eta = if speed > 0.0 {
            let left = total.saturating_sub(done) as f64 / speed;
            format!(" · {} {:.0}s", t("剩余", "left"), left)
        } else {
            String::new()
        };
        format!(
            "  ⬇ {:.1}% {} {}/{} · {}/s{}",
            frac * 100.0,
            bar,
            fmt_bytes(done),
            fmt_bytes(total),
            fmt_bytes(speed as u64),
            eta
        )
    } else {
        format!(
            "  ⬇ {} · {}/s",
            fmt_bytes(done),
            fmt_bytes(speed as u64)
        )
    };
    let (cols, _) = term_size();
    print!("\r\x1b[2K{}", tc(DIM, &fit_plain(&line, cols)));
    let _ = std::io::stdout().flush();
}

fn update_self() -> Result<String, String> {
    let api = format!("https://api.github.com/repos/{}/releases/latest", GITHUB_REPO);
    println!(
        "{}",
        tc(
            CYAN,
            &t(
                &format!("① 检查最新版本（{} 个镜像测速）", gh_mirrors().len()),
                &format!("1/4 Checking latest release ({} mirrors)", gh_mirrors().len())
            )
        )
    );
    // 逐个镜像拉取 release 元数据并测速，选最快可达的
    let mut best: Option<(String, String, String, f64)> = None;
    let mirrors = gh_mirrors();
    for (i, (_, prefix)) in mirrors.iter().enumerate() {
        let url = with_mirror(prefix, &api);
        let label = if prefix.is_empty() {
            t("直连", "direct")
        } else {
            prefix.to_string()
        };
        let (secs, body) = match probe_url(&url, Duration::from_secs(6)) {
            Some(x) => x,
            None => {
                println!(
                    "{}",
                    tc(
                        DIM,
                        &t(
                            &format!("  [{}/{}] {} 不可用", i + 1, mirrors.len(), label),
                            &format!("  [{}/{}] {} unreachable", i + 1, mirrors.len(), label)
                        )
                    )
                );
                continue;
            }
        };
        let v: Value = match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let (tag, asset) = match pick_asset(&v) {
            Some(x) => x,
            None => continue,
        };
        println!(
            "{}",
            tc(
                DIM,
                &t(
                    &format!("  [{}/{}] {} 测速 {:.2}s · {}", i + 1, mirrors.len(), label, secs, tag),
                    &format!("  [{}/{}] {} {:.2}s · {}", i + 1, mirrors.len(), label, secs, tag)
                )
            )
        );
        if best.as_ref().map(|b| secs < b.3).unwrap_or(true) {
            best = Some((prefix.to_string(), tag, asset, secs));
        }
    }
    let (prefix, tag, asset_url, _) = best.ok_or_else(|| {
        t("无法获取版本信息（GitHub 镜像均不可达，或还没有 release）", "Cannot fetch release info (no GitHub mirror reachable, or no release yet)")
    })?;
    if tag.trim_start_matches('v') == SI_VERSION {
        return Ok(t(&format!("已是最新版本 v{}", SI_VERSION), &format!("Already up to date (v{})", SI_VERSION)));
    }
    let asset_name = asset_url
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string();
    let via = if prefix.is_empty() {
        t("直连", "direct")
    } else {
        prefix.clone()
    };
    println!(
        "{}",
        tc(
            CYAN,
            &t(
                &format!("② 下载 {} → {}（{}）", SI_VERSION, tag, asset_name),
                &format!("2/4 Downloading {} → {} ({})", SI_VERSION, tag, asset_name)
            )
        )
    );
    println!(
        "{}",
        tc(DIM, &t(&format!("  镜像 {}", via), &format!("  mirror {}", via)))
    );
    let bytes = download_with_progress(&with_mirror(&prefix, &asset_url))
        .ok_or_else(|| t(&format!("下载失败: {}", with_mirror(&prefix, &asset_url)), &format!("Download failed: {}", with_mirror(&prefix, &asset_url))))?;
    println!(
        "{}",
        tc(
            DIM,
            &t(
                &format!("  下载完成 {}，校验文件类型…", fmt_bytes(bytes.len() as u64)),
                &format!("  Downloaded {}, verifying file type…", fmt_bytes(bytes.len() as u64))
            )
        )
    );
    if !looks_like_executable(&bytes) {
        return Err(t(
            "下载内容不是当前平台的可执行文件，已放弃（请确认 Release 资产齐全）",
            "Downloaded content is not an executable for this platform, aborted (check release assets)",
        ));
    }
    println!(
        "{}",
        tc(
            CYAN,
            &t("③ 替换可执行文件", "3/4 Replacing executable")
        )
    );
    let exe = env::current_exe()
        .map(|p| fs::canonicalize(&p).unwrap_or_else(|_| p))
        .map_err(|e| t(&format!("无法定位当前可执行文件: {}", e), &format!("Cannot locate current executable: {}", e)))?;
    println!(
        "{}",
        tc(DIM, &t(&format!("  路径 {}", exe.display()), &format!("  path {}", exe.display())))
    );
    #[cfg(unix)]
    {
        let tmp = exe.with_extension("si-new");
        fs::write(&tmp, &bytes).map_err(|e| t(&format!("写入失败: {}（需要目录可写）", e), &format!("Write failed: {} (directory must be writable)", e)))?;
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755));
        fs::rename(&tmp, &exe).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            t(&format!("替换失败: {}", e), &format!("Replace failed: {}", e))
        })?;
    }
    #[cfg(not(unix))]
    {
        let old = exe.with_extension("old");
        let _ = fs::remove_file(&old);
        fs::rename(&exe, &old).map_err(|e| t(&format!("替换失败: {}", e), &format!("Replace failed: {}", e)))?;
        if let Err(e) = fs::write(&exe, &bytes) {
            let _ = fs::rename(&old, &exe);
            return Err(t(&format!("写入失败: {}", e), &format!("Write failed: {}", e)));
        }
    }
    Ok(t(
        &format!(
            "④ 完成：v{} → {}，重启 si 生效",
            SI_VERSION,
            tag.trim_start_matches('v')
        ),
        &format!(
            "4/4 Done: v{} → {} - restart si to take effect",
            SI_VERSION,
            tag.trim_start_matches('v')
        ),
    ))
}

/// 请求 URL 并测量总耗时，成功返回 (秒, 字节)
fn probe_url(url: &str, timeout: Duration) -> Option<(f64, Vec<u8>)> {
    let t0 = Instant::now();
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(4))
        .timeout_read(timeout)
        .build();
    let resp = agent.get(url).set("User-Agent", "si-agent/1.0").call().ok()?;
    let mut buf = Vec::new();
    resp.into_reader().read_to_end(&mut buf).ok()?;
    Some((t0.elapsed().as_secs_f64(), buf))
}

/// 下载并逐块刷新进度（Content-Length 可用时显示百分比/速度/剩余时间）
fn download_with_progress(url: &str) -> Option<Vec<u8>> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(120))
        .build();
    let resp = agent.get(url).set("User-Agent", "si-agent/1.0").call().ok()?;
    let total = resp
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let mut reader = resp.into_reader();
    let mut buf: Vec<u8> = Vec::with_capacity(total as usize);
    let mut chunk = [0u8; 32768];
    let t0 = Instant::now();
    let mut last = Instant::now();
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => return None,
        }
        if last.elapsed() >= Duration::from_millis(120) {
            draw_download_progress(buf.len() as u64, total, t0.elapsed().as_secs_f64());
            last = Instant::now();
        }
    }
    if is_tty(FD_STDOUT) && !buf.is_empty() {
        draw_download_progress(buf.len() as u64, total, t0.elapsed().as_secs_f64());
        println!();
    }
    if buf.is_empty() {
        None
    } else {
        Some(buf)
    }
}

// ---------- 内置 gateway（OpenAI 兼容 + OneBot v11 接入 QQ） ----------
fn gateway_sessions() -> &'static Mutex<HashMap<String, Vec<Value>>> {
    static S: OnceLock<Mutex<HashMap<String, Vec<Value>>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

/// agent 的 todos / cwd / 中断标记是全局状态，串行化调用避免并发串台
fn agent_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

fn trace_block(trace: &[String]) -> String {
    if trace.is_empty() {
        return String::new();
    }
    let mut s = t("\n\n🔧 工具调用：", "\n\n🔧 Tool calls:");
    for l in trace {
        s.push_str("\n  ");
        s.push_str(l);
    }
    s
}

/// 跑一轮 agent：按 key 维护会话历史，返回（回复文本, 工具调用轨迹）
fn gateway_turn(cfg: &Config, key: &str, text: &str) -> (String, Vec<String>) {
    let _g = agent_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut msgs = gateway_sessions()
        .lock()
        .unwrap()
        .get(key)
        .cloned()
        .unwrap_or_else(|| vec![system_msg()]);
    msgs.push(json!({"role": "user", "content": text}));
    let mut ui = Ui::headless(false);
    let out = run_agent(&mut msgs, cfg, &mut ui);
    let trace = ui.trace_lines();
    let reply = out.unwrap_or_else(|| t("（本轮没有产出）", "(no output this turn)"));
    if msgs.len() > 80 {
        let sys = msgs.first().cloned().unwrap_or_else(system_msg);
        let tail: Vec<Value> = msgs.iter().skip(msgs.len() - 60).cloned().collect();
        msgs = std::iter::once(sys).chain(tail).collect();
    }
    gateway_sessions()
        .lock()
        .unwrap()
        .insert(key.to_string(), msgs);
    (reply, trace)
}

struct HttpReq {
    method: String,
    path: String,
    body: Vec<u8>,
}

fn read_http(stream: &TcpStream) -> Option<HttpReq> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut it = line.split_whitespace();
    let method = it.next()?.to_string();
    let path = it.next()?.to_string();
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).ok()? == 0 {
            break;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; len];
    if len > 0 {
        reader.read_exact(&mut body).ok()?;
    }
    Some(HttpReq { method, path, body })
}

fn http_reply(stream: &mut TcpStream, code: u16, ctype: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        code,
        match code {
            200 => "OK",
            204 => "No Content",
            400 => "Bad Request",
            _ => "Not Found",
        },
        ctype,
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn http_json(stream: &mut TcpStream, code: u16, v: &Value) {
    http_reply(
        stream,
        code,
        "application/json; charset=utf-8",
        v.to_string().as_bytes(),
    );
}

/// OneBot v11 消息段 → 纯文本
fn onebot_text(m: &Value) -> String {
    match m {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|seg| {
                if seg["type"].as_str() == Some("text") {
                    seg["data"]["text"].as_str().map(|s| s.to_string())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

fn onebot_call(cfg: &Config, action: &str, body: &Value) -> Result<Value, String> {
    if cfg.onebot_api.is_empty() {
        return Err(t(
            "onebot_api 未配置（/settings onebot_api http://127.0.0.1:3000）",
            "onebot_api not set (/settings onebot_api http://127.0.0.1:3000)",
        ));
    }
    let url = format!("{}/{}", cfg.onebot_api.trim_end_matches('/'), action);
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(15))
        .build();
    let mut req = agent.post(&url).set("Content-Type", "application/json");
    if !cfg.onebot_token.is_empty() {
        req = req.set("Authorization", &format!("Bearer {}", cfg.onebot_token));
    }
    let resp = req.send_string(&body.to_string()).map_err(http_err)?;
    resp.into_json().map_err(|e| e.to_string())
}

fn onebot_handle(cfg: &Config, ev: &Value) {
    if ev["post_type"].as_str() != Some("message") {
        return;
    }
    if let (Some(sid), Some(uid)) = (ev["self_id"].as_u64(), ev["user_id"].as_u64()) {
        if sid == uid {
            return;
        }
    }
    let text = onebot_text(&ev["message"]);
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let mt = ev["message_type"].as_str().unwrap_or("");
    let (key, action, mut target) = match mt {
        "private" => (
            format!("qq-private-{}", ev["user_id"].as_u64().unwrap_or(0)),
            "send_private_msg",
            json!({"user_id": ev["user_id"]}),
        ),
        "group" => (
            format!("qq-group-{}", ev["group_id"].as_u64().unwrap_or(0)),
            "send_group_msg",
            json!({"group_id": ev["group_id"]}),
        ),
        _ => return,
    };
    println!(
        "{}",
        tc(DIM, &t(&format!("  ← QQ {}: {}", mt, text), &format!("  ← QQ {}: {}", mt, text)))
    );
    let (reply, trace) = gateway_turn(cfg, &key, text);
    println!(
        "{}",
        tc(CYAN, &format!("  → {}", trunc_out(&reply, 300)))
    );
    for l in &trace {
        println!("{}", tc(MAG, &format!("    🔧 {}", l)));
    }
    target["message"] = json!(format!("{}{}", reply, trace_block(&trace)));
    match onebot_call(cfg, action, &target) {
        Ok(_) => {}
        Err(e) => println!("{}", tc(RED, &t(&format!("  ✗ QQ 回复失败: {}", e), &format!("  ✗ QQ reply failed: {}", e)))),
    }
}

fn gateway_route(cfg: &Config, req: &HttpReq) -> (u16, Value) {
    let path = req.path.split('?').next().unwrap_or("");
    match (req.method.as_str(), path) {
        ("GET", "/health") | ("GET", "/") => (
            200,
            json!({"status": "ok", "model": cfg.model, "version": SI_VERSION}),
        ),
        ("GET", "/v1/models") => {
            let models = list_models(cfg).unwrap_or_default();
            (200, json!({"object": "list", "data": models}))
        }
        ("POST", "/v1/chat/completions") => {
            let body: Value = match serde_json::from_slice(&req.body) {
                Ok(v) => v,
                Err(e) => return (400, json!({"error": {"message": e.to_string()}})),
            };
            let prompt = body["messages"]
                .as_array()
                .and_then(|a| a.iter().rev().find(|m| m["role"] == "user"))
                .and_then(|m| m["content"].as_str())
                .unwrap_or("")
                .to_string();
            if prompt.is_empty() {
                return (400, json!({"error": {"message": "no user message"}}));
            }
            let key = format!("api-{}", body["user"].as_str().unwrap_or("default"));
            let (reply, trace) = gateway_turn(cfg, &key, &prompt);
            let content = format!("{}{}", reply, trace_block(&trace));
            let created = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            (
                200,
                json!({
                    "id": format!("chatcmpl-{}", created),
                    "object": "chat.completion",
                    "created": created,
                    "model": cfg.model,
                    "choices": [{
                        "index": 0,
                        "message": {"role": "assistant", "content": content},
                        "finish_reason": "stop"
                    }],
                    "usage": {"prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0}
                }),
            )
        }
        ("POST", "/onebot") => {
            if let Ok(ev) = serde_json::from_slice::<Value>(&req.body) {
                let cfg = cfg.clone();
                // 先回 204，避免 OneBot 上报超时重投；agent 在后台线程跑
                thread::spawn(move || onebot_handle(&cfg, &ev));
            }
            (204, Value::Null)
        }
        _ => (404, json!({"error": {"message": "not found"}})),
    }
}

fn serve(cfg: &Config, bind: &str) -> Result<(), String> {
    let addr = format!("{}:{}", bind, cfg.gateway_port);
    let listener = TcpListener::bind(&addr).map_err(|e| format!("绑定 {} 失败: {}", addr, e))?;
    println!(
        "{}",
        tc(
            CYAN,
            &t(
                &format!(
                    "si gateway 已启动 http://{}  ·  OpenAI /v1/chat/completions  ·  QQ /onebot",
                    addr
                ),
                &format!(
                    "si gateway listening on http://{}  ·  OpenAI /v1/chat/completions  ·  QQ /onebot",
                    addr
                )
            )
        )
    );
    if cfg.qq_app_id.is_empty() || cfg.qq_app_secret.is_empty() {
        println!(
            "{}",
            tc(
                DIM,
                &t(
                    "提示: 未绑定 QQ 官方机器人。用 si --qq 绑定自己的机器人应用（独立机器人账号，不用登个人号）",
                    "hint: no QQ official bot bound. Run si --qq to bind your own bot app (separate bot account, no personal login)"
                )
            )
        );
    } else {
        let bot = cfg.clone();
        thread::spawn(move || loop {
            if let Err(e) = qq_bot_once(&bot) {
                eprintln!("{}", tc(RED, &format!("[qqbot] {}", e)));
            }
            thread::sleep(Duration::from_secs(5));
        });
    }
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let cfg = cfg.clone();
        thread::spawn(move || {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
            let Some(req) = read_http(&stream) else { return };
            let (code, body) = gateway_route(&cfg, &req);
            let mut s = stream;
            if code == 204 {
                http_reply(&mut s, 204, "text/plain", b"");
            } else {
                http_json(&mut s, code, &body);
            }
        });
    }
    Ok(())
}

// ---------- 系统服务 ----------
#[cfg(unix)]
fn sh_out(cmd: &str) -> Result<String, String> {
    let out = Command::new("/bin/bash")
        .arg("-c")
        .arg(cmd)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() { format!("命令失败: {}", cmd) } else { err });
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn gateway_unit_path() -> PathBuf {
    home().join(".config/systemd/user/si-gateway.service")
}

fn gateway_unit_text(exe: &Path, bind: &str) -> String {
    format!(
        "[Unit]\nDescription=si gateway (OpenAI-compatible API + QQ official bot)\nAfter=network-online.target\nWants=network-online.target\n\n[Service]\nType=simple\nExecStart={} --serve {}\nRestart=always\nRestartSec=5\nKillMode=mixed\n\n[Install]\nWantedBy=default.target\n",
        exe.display(),
        bind
    )
}

fn install_gateway_unit(exe: &Path, bind: &str) -> Result<PathBuf, String> {
    let p = gateway_unit_path();
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs::write(&p, gateway_unit_text(exe, bind)).map_err(|e| e.to_string())?;
    Ok(p)
}

// ---------- QQ 官方机器人（QQ 开放平台 API v2） ----------
const QQ_API_BASE: &str = "https://api.sgroup.qq.com";
const QQ_TOKEN_URL: &str = "https://bots.qq.com/app/getAppAccessToken";
/// 私聊 C2C(1<<25) | 群 @(1<<30) | 频道私信(1<<12) | 频道消息/交互(1<<26)
const QQ_INTENTS: u64 = (1 << 25) | (1 << 30) | (1 << 12) | (1 << 26);
const QQ_UA: &str = "si-qqbot/1.0";

/// 允许本地自建的测试网关（SI_QQ_API_BASE / SI_QQ_TOKEN_URL）
fn qq_api_base() -> String {
    env::var("SI_QQ_API_BASE").unwrap_or_else(|_| QQ_API_BASE.to_string())
}

fn qq_token_url() -> String {
    env::var("SI_QQ_TOKEN_URL").unwrap_or_else(|_| QQ_TOKEN_URL.to_string())
}

type QqWs = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>;

fn qq_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(25))
        .build()
}

/// AppID + AppSecret -> access_token（约 2 小时有效）
fn qq_access_token(app_id: &str, secret: &str) -> Result<String, String> {
    let body = json!({"appId": app_id, "clientSecret": secret}).to_string();
    let resp = qq_agent()
        .post(&qq_token_url())
        .set("Content-Type", "application/json")
        .send_string(&body)
        .map_err(|e| t(&format!("获取 access_token 失败: {}", e), &format!("failed to get access_token: {}", e)))?;
    let v: Value = resp.into_json().map_err(|e| e.to_string())?;
    match v["access_token"].as_str() {
        Some(s) if !s.is_empty() => Ok(s.to_string()),
        _ => Err(t(
            &format!("AppID / AppSecret 无效: {}", v),
            &format!("invalid AppID / AppSecret: {}", v),
        )),
    }
}

fn qq_gateway_url(token: &str) -> Result<String, String> {
    let resp = qq_agent()
        .get(&format!("{}/gateway", qq_api_base()))
        .set("Authorization", &format!("QQBot {}", token))
        .set("User-Agent", QQ_UA)
        .call()
        .map_err(|e| format!("获取 QQ 网关地址失败: {}", e))?;
    let v: Value = resp.into_json().map_err(|e| e.to_string())?;
    v["url"]
        .as_str()
        .map(|s| s.to_string())
        .ok_or_else(|| format!("QQ 网关响应异常: {}", v))
}

fn set_ws_timeout(ws: &QqWs, d: Duration) {
    match ws.get_ref() {
        tungstenite::stream::MaybeTlsStream::Plain(s) => {
            let _ = s.set_read_timeout(Some(d));
        }
        tungstenite::stream::MaybeTlsStream::Rustls(s) => {
            let _ = s.sock.set_read_timeout(Some(d));
        }
        _ => {}
    }
}

/// 连上网关并完成 Identify，返回（连接, 心跳间隔）
fn qq_ws_connect(token: &str) -> Result<(QqWs, Duration), String> {
    let url = qq_gateway_url(token)?;
    let mut req = tungstenite::client::IntoClientRequest::into_client_request(url.as_str())
        .map_err(|e| format!("QQ 网关地址无效: {}", e))?;
    let ua = tungstenite::http::HeaderValue::from_static(QQ_UA);
    req.headers_mut().insert("User-Agent", ua);
    let (mut ws, _) = tungstenite::connect(req).map_err(|e| format!("连接 QQ 网关失败: {}", e))?;
    let first = ws.read().map_err(|e| format!("读取 Hello 失败: {}", e))?;
    let hv: Value = serde_json::from_str(first.to_text().unwrap_or("{}")).unwrap_or_else(|_| json!({}));
    if hv["op"].as_u64() != Some(10) {
        return Err(format!("QQ 网关握手异常: {}", hv));
    }
    let hb_ms = hv["d"]["heartbeat_interval"].as_u64().unwrap_or(41250);
    let hb = Duration::from_millis(((hb_ms as f64) * 0.8) as u64);
    let identify = json!({"op": 2, "d": {
        "token": format!("QQBot {}", token),
        "intents": QQ_INTENTS,
        "shard": [0, 1],
        "properties": {"$os": "linux", "$browser": QQ_UA, "$device": QQ_UA}
    }});
    ws.send(tungstenite::Message::Text(identify.to_string().into()))
        .map_err(|e| format!("发送 Identify 失败: {}", e))?;
    // 短超时读，便于按时发心跳
    set_ws_timeout(&ws, Duration::from_millis(500));
    Ok((ws, hb))
}

/// 读一条事件（带心跳）；超时返回 None
fn qq_next(ws: &mut QqWs, hb: Duration, last: &mut Instant, seq: Option<u64>) -> Option<Value> {
    loop {
        if last.elapsed() >= hb {
            let m = json!({"op": 1, "d": seq}).to_string();
            if ws.send(tungstenite::Message::Text(m.into())).is_err() {
                return None;
            }
            *last = Instant::now();
        }
        match ws.read() {
            Ok(msg) => {
                if msg.is_close() {
                    return None;
                }
                let txt = msg.to_text().unwrap_or("");
                if txt.is_empty() {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(txt) {
                    return Some(v);
                }
            }
            Err(tungstenite::Error::Io(ref e))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => return None,
        }
    }
}

fn qq_clean_text(s: &str) -> String {
    let s = s.trim();
    let s = match s.strip_prefix("<") {
        Some(rest) if rest.starts_with('@') => match rest.split_once('>') {
            Some((_, r)) => r.trim(),
            None => s,
        },
        _ => s,
    };
    s.to_string()
}

fn split_chars(s: &str, n: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cnt = 0usize;
    for ch in s.chars() {
        cur.push(ch);
        cnt += 1;
        if cnt >= n {
            out.push(std::mem::take(&mut cur));
            cnt = 0;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn qq_send(kind: &str, chat_id: &str, msg_id: &str, text: &str, token: &str) -> Result<(), String> {
    if text.trim().is_empty() || chat_id.is_empty() {
        return Ok(());
    }
    let path = match kind {
        "c2c" => format!("{}/v2/users/{}/messages", qq_api_base(), chat_id),
        "group" => format!("{}/v2/groups/{}/messages", qq_api_base(), chat_id),
        "dm" => format!("{}/dms/{}/messages", qq_api_base(), chat_id),
        _ => format!("{}/channels/{}/messages", qq_api_base(), chat_id),
    };
    let mut seq = 0u32;
    for chunk in split_chars(text, 1500) {
        seq += 1;
        let mut body = json!({"content": chunk, "msg_type": 0, "msg_seq": seq});
        if !msg_id.is_empty() {
            body["msg_id"] = json!(msg_id);
        }
        let r = qq_agent()
            .post(&path)
            .set("Authorization", &format!("QQBot {}", token))
            .set("Content-Type", "application/json")
            .set("User-Agent", QQ_UA)
            .send_string(&body.to_string());
        match r {
            Ok(_) => {}
            Err(ureq::Error::Status(code, resp)) => {
                let msg = resp.into_string().unwrap_or_default();
                return Err(format!("QQ 发送失败 HTTP {}: {}", code, trunc_out(&msg, 200)));
            }
            Err(e) => return Err(format!("QQ 发送失败: {}", e)),
        }
    }
    Ok(())
}

fn qq_dispatch(cfg: &Config, token: &str, ev: &str, d: &Value) -> Result<(), String> {
    let msg_id = d["id"].as_str().unwrap_or("").to_string();
    match ev {
        "READY" => {
            let u = &d["user"];
            println!(
                "{}",
                tc(
                    GREEN,
                    &t(
                        &format!(
                            "QQ 机器人已上线: {}（{}）",
                            u["username"].as_str().unwrap_or("?"),
                            u["id"].as_str().unwrap_or("?")
                        ),
                        &format!(
                            "QQ bot online: {} ({})",
                            u["username"].as_str().unwrap_or("?"),
                            u["id"].as_str().unwrap_or("?")
                        )
                    )
                )
            );
            Ok(())
        }
        "C2C_MESSAGE_CREATE" | "GROUP_AT_MESSAGE_CREATE" | "AT_MESSAGE_CREATE" | "DIRECT_MESSAGE_CREATE" => {
            let text = qq_clean_text(d["content"].as_str().unwrap_or(""));
            if text.is_empty() {
                return Ok(());
            }
            let (kind, chat_id, key) = match ev {
                "C2C_MESSAGE_CREATE" => {
                    let oid = d["author"]["user_openid"].as_str().unwrap_or("");
                    ("c2c", oid.to_string(), format!("qqbot-c2c-{}", oid))
                }
                "GROUP_AT_MESSAGE_CREATE" => {
                    let gid = d["group_openid"].as_str().unwrap_or("");
                    ("group", gid.to_string(), format!("qqbot-group-{}", gid))
                }
                "DIRECT_MESSAGE_CREATE" => {
                    let gid = d["guild_id"].as_str().unwrap_or("");
                    ("dm", gid.to_string(), format!("qqbot-dm-{}", gid))
                }
                _ => {
                    let ch = d["channel_id"].as_str().unwrap_or("");
                    ("channel", ch.to_string(), format!("qqbot-ch-{}", ch))
                }
            };
            if chat_id.is_empty() {
                return Ok(());
            }
            println!(
                "{}",
                tc(DIM, &format!("  ← QQ {}: {}", kind, trunc_out(&text, 80)))
            );
            let (reply, trace) = gateway_turn(cfg, &key, &text);
            println!("{}", tc(CYAN, &format!("  → {}", trunc_out(&reply, 200))));
            for l in &trace {
                println!("{}", tc(MAG, &format!("    🔧 {}", l)));
            }
            qq_send(kind, &chat_id, &msg_id, &format!("{}{}", reply, trace_block(&trace)), token)
        }
        _ => Ok(()),
    }
}

/// 连一次网关跑到 READY，返回（机器人名, 机器人 id）
fn qq_probe(app_id: &str, secret: &str, secs: u64) -> Result<(String, String), String> {
    let token = qq_access_token(app_id, secret)?;
    let (mut ws, hb) = qq_ws_connect(&token)?;
    let mut last = Instant::now();
    let start = Instant::now();
    let mut seq: Option<u64> = None;
    while start.elapsed() < Duration::from_secs(secs) {
        let Some(v) = qq_next(&mut ws, hb, &mut last, seq) else {
            return Err(t(
                "QQ 网关连接中断（凭据无效或机器人未上线）",
                "QQ gateway connection dropped (bad credentials or bot offline)",
            ));
        };
        if let Some(s) = v["s"].as_u64() {
            seq = Some(s);
        }
        if v["t"].as_str() == Some("READY") {
            let u = &v["d"]["user"];
            let name = u["username"].as_str().unwrap_or("?").to_string();
            let id = u["id"].as_str().unwrap_or("?").to_string();
            let _ = ws.close(None);
            return Ok((name, id));
        }
        if v["op"].as_u64() == Some(9) {
            return Err(t(
                "鉴权被拒绝：AppID/AppSecret 不对，或机器人还没上线",
                "auth rejected: wrong AppID/AppSecret, or the bot is not online",
            ));
        }
    }
    Err(t(
        "等待 QQ 网关 READY 超时",
        "timed out waiting for QQ gateway READY",
    ))
}

fn qq_bot_once(cfg: &Config) -> Result<(), String> {
    let token = qq_access_token(&cfg.qq_app_id, &cfg.qq_app_secret)?;
    let (mut ws, hb) = qq_ws_connect(&token)?;
    let mut last = Instant::now();
    let mut seq: Option<u64> = None;
    loop {
        let v = match qq_next(&mut ws, hb, &mut last, seq) {
            Some(v) => v,
            None => return Err(t("QQ 网关连接中断", "QQ gateway connection dropped").into()),
        };
        if let Some(s) = v["s"].as_u64() {
            seq = Some(s);
        }
        match v["op"].as_u64() {
            Some(0) => {
                let ev = v["t"].as_str().unwrap_or("").to_string();
                qq_dispatch(cfg, &token, &ev, &v["d"])?;
            }
            Some(7) | Some(9) => return Ok(()),
            _ => {}
        }
    }
}

// ---------- QQ 机器人扫码创建（对齐 Hermes qqbot/onboard.py） ----------
const QQ_ONBOARD_CREATE: &str = "/lite/create_bind_task";
const QQ_ONBOARD_POLL: &str = "/lite/poll_bind_result";

fn qq_portal_host() -> String {
    env::var("SI_QQ_PORTAL_HOST")
        .or_else(|_| env::var("QQ_PORTAL_HOST"))
        .unwrap_or_else(|_| "q.qq.com".to_string())
}

fn qq_portal_post(path: &str, payload: &Value) -> Result<Value, String> {
    // q.qq.com 必须要 Accept: application/json，否则回 JS 反爬页
    let resp = qq_agent()
        .post(&format!("https://{}{}", qq_portal_host(), path))
        .set("Content-Type", "application/json")
        .set("Accept", "application/json")
        .set("User-Agent", QQ_UA)
        .send_string(&payload.to_string())
        .map_err(|e| format!("{} 请求失败: {}", path, e))?;
    let v: Value = resp
        .into_json()
        .map_err(|e| format!("{} 响应不是 JSON: {}", path, e))?;
    if v["retcode"].as_i64().unwrap_or(-1) != 0 {
        return Err(format!(
            "{} 失败: {}",
            path,
            v["msg"].as_str().unwrap_or("unknown")
        ));
    }
    Ok(v["data"].clone())
}

/// 本地生成的 AES-256 密钥（base64），随创建任务传给腾讯，只用来解回 AppSecret
fn qq_bind_key() -> Result<String, String> {
    use base64::Engine;
    use std::io::Read as _;
    let mut b = [0u8; 32];
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .map_err(|e| format!("读取 /dev/urandom 失败: {}", e))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(b))
}

/// bot_encrypt_secret = base64(IV(12) ‖ ciphertext ‖ tag(16))
fn qq_decrypt_secret(enc_b64: &str, key_b64: &str) -> Result<String, String> {
    use aes_gcm::aead::{Aead, KeyInit};
    use base64::Engine;
    let eng = base64::engine::general_purpose::STANDARD;
    let raw = eng
        .decode(enc_b64)
        .map_err(|e| format!("密文 base64 解码失败: {}", e))?;
    let key = eng
        .decode(key_b64)
        .map_err(|e| format!("密钥解码失败: {}", e))?;
    if raw.len() < 28 {
        return Err("密文长度不足".to_string());
    }
    let cipher = aes_gcm::Aes256Gcm::new_from_slice(&key).map_err(|e| e.to_string())?;
    let nonce = aes_gcm::Nonce::try_from(&raw[..12]).map_err(|_| "nonce 长度不对".to_string())?;
    let pt = cipher
        .decrypt(&nonce, &raw[12..])
        .map_err(|_| t("解密 AppSecret 失败（密钥不匹配）", "failed to decrypt AppSecret (key mismatch)"))?;
    String::from_utf8(pt).map_err(|e| e.to_string())
}

fn qq_qr_png(url: &str) -> Option<PathBuf> {
    let p = conf_dir().join("qq-connect.png");
    if let Some(d) = p.parent() {
        let _ = fs::create_dir_all(d);
    }
    let ok = Command::new("qrencode")
        .arg("-o")
        .arg(&p)
        .arg("-s")
        .arg("6")
        .arg(url)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    ok.then_some(p)
}

/// 扫码创建机器人：create_bind_task → 给二维码 → 轮询 → 解密 AppSecret
fn qq_qr_register(secs: u64) -> Result<(String, String), String> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut refreshes = 0;
    loop {
        let key = qq_bind_key()?;
        let data = qq_portal_post(QQ_ONBOARD_CREATE, &json!({"key": key}))?;
        let task_id = data["task_id"].as_str().unwrap_or("").to_string();
        if task_id.is_empty() {
            return Err("create_bind_task 没有返回 task_id".to_string());
        }
        let url = format!(
            "https://{}/qqbot/openclaw/connect.html?task_id={}&_wv=2&source=si",
            qq_portal_host(),
            task_id
        );
        println!(
            "{}",
            tc(
                CYAN,
                &t(
                    "用手机 QQ 扫码即可自动创建并绑定一个机器人（独立机器人账号，头像带「机器人」标识，不用你的大号）",
                    "Scan with QQ on your phone to auto-create and bind a bot (a separate bot account, not your personal one)"
                )
            )
        );
        match qq_qr_png(&url) {
            Some(p) => println!(
                "{}",
                t(
                    &format!("二维码图片: {}（或直接在手机 QQ 里打开下面的链接）", p.display()),
                    &format!("QR image: {} (or open the link below in QQ)", p.display())
                )
            ),
            None => println!(
                "{}",
                t(
                    "没装 qrencode，直接在手机 QQ 里打开下面的链接",
                    "qrencode not installed; open the link below in QQ"
                )
            ),
        }
        println!("{}", url);
        while Instant::now() < deadline {
            if let Ok(d) = qq_portal_post(QQ_ONBOARD_POLL, &json!({"task_id": task_id})) {
                match d["status"].as_u64().unwrap_or(0) {
                    2 => {
                        let app_id = d["bot_appid"].as_str().unwrap_or("").to_string();
                        let secret =
                            qq_decrypt_secret(d["bot_encrypt_secret"].as_str().unwrap_or(""), &key)?;
                        let openid = d["user_openid"].as_str().unwrap_or("");
                        println!(
                            "{}",
                            tc(
                                GREEN,
                                &t(
                                    &format!("扫码完成！AppID {}", app_id),
                                    &format!("Scan complete! AppID {}", app_id)
                                )
                            )
                        );
                        if !openid.is_empty() {
                            println!(
                                "{}",
                                t(
                                    &format!("扫码的 OpenID: {}", openid),
                                    &format!("Scanner OpenID: {}", openid)
                                )
                            );
                        }
                        return Ok((app_id, secret));
                    }
                    3 => {
                        if refreshes >= 3 {
                            return Err(t(
                                "二维码连续过期 4 次，已放弃",
                                "QR expired 4 times; giving up",
                            ));
                        }
                        refreshes += 1;
                        println!(
                            "{}",
                            tc(
                                YELLOW,
                                &t(
                                    &format!("二维码过期，刷新中…（{}/3）", refreshes),
                                    &format!("QR expired, refreshing… ({}/3)", refreshes)
                                )
                            )
                        );
                        break;
                    }
                    _ => {}
                }
            }
            thread::sleep(Duration::from_secs(2));
        }
        if Instant::now() >= deadline {
            return Err(t(
                &format!("等待扫码超时（{} 秒）", secs),
                &format!("timed out waiting for scan ({}s)", secs),
            ));
        }
    }
}

#[cfg(unix)]
fn prompt_line(label: &str) -> Result<String, String> {
    print!("{}", label);
    let _ = std::io::stdout().flush();
    let mut s = String::new();
    std::io::stdin()
        .read_line(&mut s)
        .map_err(|e| e.to_string())?;
    Ok(s.trim().to_string())
}

#[cfg(unix)]
fn qq_setup(cfg: &mut Config, bind: &str) -> Result<String, String> {
    let mut app_id = cfg.qq_app_id.clone();
    let mut secret = cfg.qq_app_secret.clone();
    if app_id.is_empty() || secret.is_empty() {
        match qq_qr_register(600) {
            Ok((a, s)) => {
                app_id = a;
                secret = s;
            }
            Err(e) => {
                println!(
                    "{}",
                    tc(
                        YELLOW,
                        &t(
                            &format!("扫码创建没成功: {}。改用手动填（也可稍后重跑 si --qq）", e),
                            &format!("Scan-to-create failed: {}. Falling back to manual entry (or rerun si --qq later)", e)
                        )
                    )
                );
                println!(
                    "{}",
                    tc(
                        DIM,
                        &t(
                            "AppID / AppSecret 在 https://q.qq.com/ 的「开发设置」里；群里 @ 要靠「功能配置」的群聊权限",
                            "AppID / AppSecret live under dev settings on https://q.qq.com/ ; group @ needs the group permission enabled"
                        )
                    )
                );
                app_id = prompt_line(&t("AppID: ", "AppID: "))?;
                secret = prompt_line(&t("AppSecret: ", "AppSecret: "))?;
            }
        }
    }
    if app_id.is_empty() || secret.is_empty() {
        return Err(t(
            "AppID / AppSecret 不能为空",
            "AppID / AppSecret must not be empty",
        ));
    }
    println!(
        "{}",
        tc(
            DIM,
            &t(
                "验证凭据：取 access_token → 连网关 → 等 READY…",
                "validating: access_token → gateway → READY…"
            )
        )
    );
    let (name, id) = qq_probe(&app_id, &secret, 25)?;
    println!(
        "{}",
        tc(
            GREEN,
            &t(
                &format!("QQ 机器人: {}（{}）", name, id),
                &format!("QQ bot: {} ({})", name, id)
            )
        )
    );
    cfg.qq_app_id = app_id;
    cfg.qq_app_secret = secret;
    save_cfg(cfg);
    let exe = env::current_exe()
        .map(|p| fs::canonicalize(&p).unwrap_or_else(|_| p))
        .map_err(|e| e.to_string())?;
    let unit = install_gateway_unit(&exe, bind)?;
    sh_out("systemctl --user daemon-reload")?;
    sh_out("systemctl --user enable si-gateway.service")?;
    sh_out("systemctl --user restart si-gateway.service")?;
    thread::sleep(Duration::from_secs(3));
    let active = sh_out("systemctl --user is-active si-gateway")
        .unwrap_or_default()
        .trim()
        .to_string();
    Ok(t(
        &format!(
            "完成：凭据已保存到 {}（不读 Hermes 的配置）\nsi-gateway.service 已 enable + restart（当前 {}），开机自启已开启\nunit: {}\n\n现在在 QQ 里私聊机器人「{}」，或在群里 @它，就会自动回复（含工具调用轨迹）\n日志: journalctl --user -u si-gateway -f",
            conf_file().display(),
            active,
            unit.display(),
            name
        ),
        &format!(
            "Done: credentials saved to {} (Hermes config is never read)\nsi-gateway.service enabled and restarted (now {}), autostart on\nunit: {}\n\nNow DM the bot「{}」or @ it in a group; it replies with a tool-call trace\nlogs: journalctl --user -u si-gateway -f",
            conf_file().display(),
            active,
            unit.display(),
            name
        ),
    ))
}

#[cfg(not(unix))]
fn qq_setup(_cfg: &mut Config, _bind: &str) -> Result<String, String> {
    Err("si --qq 目前只支持 Linux（systemd 用户服务）".to_string())
}

/// si --service install|uninstall|status：管理开机自启
#[cfg(unix)]
fn service_ctl(cfg: &Config, bind: &str, sub: &str) -> Result<String, String> {
    match sub {
        "install" | "enable" => {
            let exe = env::current_exe()
                .map(|p| fs::canonicalize(&p).unwrap_or_else(|_| p))
                .map_err(|e| e.to_string())?;
            let unit = install_gateway_unit(&exe, bind)?;
            sh_out("systemctl --user daemon-reload")?;
            sh_out("systemctl --user enable si-gateway.service")?;
            sh_out("systemctl --user restart si-gateway.service")?;
            Ok(t(
                &format!(
                    "已安装并启动 si-gateway.service（{}），开机自启已开启\n端口 127.0.0.1:{} · 查看日志: journalctl --user -u si-gateway -f",
                    unit.display(),
                    cfg.gateway_port
                ),
                &format!(
                    "Installed and started si-gateway.service ({}), enabled at boot\nport 127.0.0.1:{} · logs: journalctl --user -u si-gateway -f",
                    unit.display(),
                    cfg.gateway_port
                ),
            ))
        }
        "uninstall" | "disable" | "remove" => {
            let _ = sh_out("systemctl --user disable --now si-gateway.service");
            let p = gateway_unit_path();
            let _ = fs::remove_file(&p);
            let _ = sh_out("systemctl --user daemon-reload");
            Ok(t(
                &format!("已停止并删除 {}", p.display()),
                &format!("Stopped and removed {}", p.display()),
            ))
        }
        "status" => {
            let active = sh_out("systemctl --user is-active si-gateway").unwrap_or_default();
            let enabled = sh_out("systemctl --user is-enabled si-gateway").unwrap_or_default();
            let bot = if cfg.qq_app_id.is_empty() {
                t("未绑定", "not bound")
            } else {
                format!("AppID {}", cfg.qq_app_id)
            };
            Ok(t(
                &format!(
                    "si-gateway: {} · 开机自启: {}\nQQ 机器人: {}\n端口: 127.0.0.1:{}",
                    active.trim(),
                    enabled.trim(),
                    bot,
                    cfg.gateway_port
                ),
                &format!(
                    "si-gateway: {} · enabled at boot: {}\nQQ bot: {}\nport: 127.0.0.1:{}",
                    active.trim(),
                    enabled.trim(),
                    bot,
                    cfg.gateway_port
                ),
            ))
        }
        _ => Err(t(
            &format!("未知子命令: {}（可用 install / uninstall / status）", sub),
            &format!("Unknown subcommand: {} (install / uninstall / status)", sub),
        )),
    }
}

#[cfg(not(unix))]
fn service_ctl(_cfg: &Config, _bind: &str, _sub: &str) -> Result<String, String> {
    Err("si --service 目前只支持 Linux（systemd 用户服务）".to_string())
}

// ---------- REPL ----------
fn repl(cfg: &mut Config, mut messages: Vec<Value>) {
    if user_turns(&messages) == 0 {
        archive_stale_current();
    }
    let tty = is_tty(FD_STDIN);
    if tty {
        menu_init(cfg);
        menu_enter();
        if let Ok(models) = list_models(cfg) {
            update_model_cache(&models);
            apply_ctx_limit(&models, &cfg.model);
        }
    }
    banner(cfg);
    update_ctx_usage(&messages);
    if tty {
        match rustyline::Editor::<SiHelper, rustyline::history::DefaultHistory>::new() {
            Ok(mut rl) => {
                rl.set_helper(Some(SiHelper));
                loop {
                    let prompt = format!("\x1b[36m{} ❯ \x1b[0m", t("你", "you"));
                    match rl.readline(&prompt) {
                        Ok(line) => {
                            let line = line.trim().to_string();
                            if line.is_empty() {
                                continue;
                            }
                            if line.starts_with('/') {
                                if handle_slash(&line, cfg, &mut messages) {
                                    break;
                                }
                                continue;
                            }
                            messages.push(json!({"role": "user", "content": line}));
                            do_turn(cfg, &mut messages);
                            save_session(&messages);
                        }
                        Err(rustyline::error::ReadlineError::Interrupted) => {
                            println!();
                            continue;
                        }
                        Err(rustyline::error::ReadlineError::Eof) => {
                            println!();
                            break;
                        }
                        Err(e) => {
                            println!("{}", tc(RED, &t(&format!("读取输入失败: {}", e), &format!("Failed to read input: {}", e))));
                            break;
                        }
                    }
                }
                drop(rl);
            }
            Err(e) => {
                println!("{}", tc(RED, &t(&format!("初始化行编辑器失败: {}", e), &format!("Failed to init line editor: {}", e))));
                return;
            }
        }
    } else {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        loop {
            print!("{} ❯ ", t("你", "you"));
            let _ = std::io::stdout().flush();
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => {
                    println!();
                    break;
                }
                Ok(_) => {}
                Err(_) => {
                    println!();
                    break;
                }
            }
            let line = line.trim().to_string();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('/') {
                if handle_slash(&line, cfg, &mut messages) {
                    break;
                }
                continue;
            }
            messages.push(json!({"role": "user", "content": line}));
            do_turn(cfg, &mut messages);
            save_session(&messages);
        }
    }
    if tty {
        menu_leave();
    }
    let turns = messages.iter().filter(|m| m["role"] == "user").count();
    save_session(&messages);
    println!(
        "{}",
        tc(DIM, &t(&format!("已保存 {} 轮对话 · si -c 可继续", turns), &format!("Saved {} turns · si -c to continue", turns)))
    );
}

// ---------- 入口 ----------
fn usage() -> String {
    t(
        "usage: si [-h] [-c] [-m MODEL] [--base-url BASE_URL] [--models] [--jobs]\n              [--logs ID] [--kill ID] [--update] [--serve [BIND]] [--qq [BIND]]\n              [--service install|uninstall|status] [prompt]\n\nsi — 终端 agent（工具: bash + bing 搜索 + 文件读写，支持后台任务与自更新）\n     --serve    启动内置 gateway：OpenAI 兼容 /v1/chat/completions + OneBot v11 /onebot\n     --qq       绑定自己的 QQ 官方机器人（AppID/AppSecret 存本地，独立机器人账号）并设为开机自启\n     --service  管理 gateway 的 systemd 用户服务（install / uninstall / status）",
        "usage: si [-h] [-c] [-m MODEL] [--base-url BASE_URL] [--models] [--jobs]\n              [--logs ID] [--kill ID] [--update] [--serve [BIND]] [--qq [BIND]]\n              [--service install|uninstall|status] [prompt]\n\nsi — terminal agent (tools: bash + bing search + file IO, background tasks, self-update)\n     --serve    start the built-in gateway: OpenAI-compatible /v1/chat/completions + OneBot v11 /onebot\n     --qq       bind your own QQ official bot (AppID/AppSecret stored locally, separate bot account) and enable it at boot\n     --service  manage the gateway systemd user service (install / uninstall / status)",
    )
}

fn main() {
    setup_signals();
    let mut cfg = load_cfg();
    let args: Vec<String> = env::args().skip(1).collect();
    let mut prompt: Option<String> = None;
    let mut cont = false;
    let mut model: Option<String> = None;
    let mut base_url: Option<String> = None;
    let mut models_flag = false;
    let mut jobs_flag = false;
    let mut update_flag = false;
    let mut serve_flag = false;
    let mut serve_bind = "127.0.0.1".to_string();
    let mut qq_flag = false;
    let mut service_cmd: Option<String> = None;
    let mut logs: Option<String> = None;
    let mut kill: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "-h" | "--help" => {
                println!("{}", usage());
                return;
            }
            "--version" => {
                println!("si v{}", SI_VERSION);
                return;
            }
            "-c" | "--continue" => cont = true,
            "-m" | "--model" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("error: argument -m/--model: expected one argument");
                    std::process::exit(2);
                }
                model = Some(args[i].clone());
            }
            "--base-url" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("error: argument --base-url: expected one argument");
                    std::process::exit(2);
                }
                base_url = Some(args[i].clone());
            }
            "--models" => models_flag = true,
            "--jobs" => jobs_flag = true,
            "--update" => update_flag = true,
            "--serve" => {
                serve_flag = true;
                // 可选 bind 地址：si --serve 0.0.0.0
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') && next.parse::<u16>().is_err() {
                        serve_bind = next.clone();
                        i += 1;
                    }
                }
            }
            "--qq" => {
                qq_flag = true;
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') && next.parse::<u16>().is_err() {
                        serve_bind = next.clone();
                        i += 1;
                    }
                }
            }
            "--service" => {
                i += 1;
                let sub = args.get(i).cloned().unwrap_or_else(|| "install".to_string());
                service_cmd = Some(sub);
            }
            "--logs" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("error: argument --logs: expected one argument");
                    std::process::exit(2);
                }
                logs = Some(args[i].clone());
            }
            "--kill" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("error: argument --kill: expected one argument");
                    std::process::exit(2);
                }
                kill = Some(args[i].clone());
            }
            _ if a.starts_with('-') => {
                eprintln!("usage: si [-h] ...\nsi: error: unrecognized arguments: {}", a);
                std::process::exit(2);
            }
            _ => {
                if prompt.is_none() {
                    prompt = Some(a.clone());
                } else {
                    eprintln!("usage: si [-h] ...\nsi: error: unrecognized arguments: {}", a);
                    std::process::exit(2);
                }
            }
        }
        i += 1;
    }
    if let Some(m) = model {
        cfg.model = m;
    }
    if let Some(b) = base_url {
        cfg.base_url = b;
    }
    if models_flag {
        cmd_models(&cfg, "");
        return;
    }
    if jobs_flag {
        cmd_jobs();
        return;
    }
    if update_flag {
        match update_self() {
            Ok(msg) => println!("{}", tc(GREEN, &msg)),
            Err(e) => {
                println!("{}", tc(RED, &e));
                std::process::exit(1);
            }
        }
        return;
    }
    if qq_flag {
        match qq_setup(&mut cfg, &serve_bind) {
            Ok(msg) => println!("{}", tc(GREEN, &msg)),
            Err(e) => {
                println!("{}", tc(RED, &e));
                std::process::exit(1);
            }
        }
        return;
    }
    if let Some(sub) = service_cmd {
        match service_ctl(&cfg, &serve_bind, &sub) {
            Ok(msg) => println!("{}", tc(GREEN, &msg)),
            Err(e) => {
                println!("{}", tc(RED, &e));
                std::process::exit(1);
            }
        }
        return;
    }
    if serve_flag {
        if let Err(e) = serve(&cfg, &serve_bind) {
            eprintln!("{}", tc(RED, &e));
            std::process::exit(1);
        }
        return;
    }
    if let Some(id) = logs {
        cmd_logs(&id, 40);
        return;
    }
    if let Some(id) = kill {
        cmd_kill(&id);
        return;
    }
    if cont {
        let messages = fs::read_to_string(sessions_dir().join("current.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok());
        let messages = match messages {
            Some(m) => {
                println!("{}", tc(DIM, &t("已恢复上次会话", "Last session restored")));
                m
            }
            None => vec![system_msg()],
        };
        repl(&mut cfg, messages);
        return;
    }
    if let Some(p) = prompt {
        let mut messages = vec![
            system_msg(),
            json!({"role": "user", "content": p}),
        ];
        do_turn(&cfg, &mut messages);
        // 单次模式不覆盖可恢复会话（current.json），单独存档
        let _ = fs::create_dir_all(sessions_dir());
        let fnm = format!("oneshot-{}.json", now_fmt("%Y%m%d-%H%M%S"));
        if let Ok(s) = serde_json::to_string(&messages) {
            let _ = fs::write(sessions_dir().join(fnm), s);
        }
        return;
    }
    repl(&mut cfg, vec![system_msg()]);
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::MutexGuard;

    /// 待办队列是进程级全局状态，碰它们的用例必须串行
    fn serial() -> MutexGuard<'static, ()> {
        static L: OnceLock<Mutex<()>> = OnceLock::new();
        L.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn accum_args_incremental_and_full() {
        assert_eq!(accum_args("", "{\"a\""), "{\"a\"");
        assert_eq!(accum_args("{\"a\"", ":1}"), "{\"a\":1}");
        // 全量重发且已完整：替换而非拼接
        assert_eq!(accum_args("{\"a\"", "{\"a\":1}"), "{\"a\":1}");
        // 相同内容重复推送
        assert_eq!(accum_args("{\"a\":1}", "{\"a\":1}"), "{\"a\":1}");
    }

    #[test]
    fn rss_tags_entities() {
        let xml = "<item><title>A &amp; B</title><link>https://x.y/?a=1&amp;b=2</link><description>&lt;p&gt;hi&lt;/p&gt;</description></item>";
        let items = xml_items(xml);
        assert_eq!(items.len(), 1);
        let t = tag_text(&items[0], "title").unwrap();
        assert_eq!(t, "A & B");
        let d = tag_text(&items[0], "description").unwrap();
        assert_eq!(strip_tags(&d), "hi");
        assert_eq!(unescape("&#x4e2d;&#25991;"), "中文");
    }

    #[test]
    fn path_expansion_and_trunc() {
        let s = expand_path("~");
        assert_eq!(s, normalize_abs(home()));
        let t = expand_path("foo/../bar");
        assert!(t.ends_with("bar"));
        assert_eq!(trunc_out("abcdef", 4), "ab\n…[输出过长，中间省略 2 字符]…\nef");
        assert_eq!(headtail("abcdef", 4), "ab\n…[中间省略 2 字符]…\nef");
        assert_eq!(headtail("字符串字符串", 4), "字符\n…[中间省略 2 字符]…\n符串");
    }

    #[test]
    fn file_tools_roundtrip() {
        let dir = env::temp_dir().join(format!("si-test-{}", random_hex2()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.txt");
        let p = f.to_string_lossy().to_string();
        let w = write_file_tool(&p, "hello\nworld\n");
        assert!(w.starts_with('✓'));
        assert!(f.exists());
        let r = read_file_tool(&p, 1, None);
        assert!(r.contains("1\thello") && r.contains("2\tworld"));
        let e = edit_file_tool(&p, "world", "rust", false);
        assert!(e.contains("已替换 1 处"));
        assert_eq!(fs::read_to_string(&f).unwrap(), "hello\nrust\n");
        assert!(f.with_file_name("a.txt.si-bak").exists());
        assert!(edit_file_tool(&p, "nope", "x", false).starts_with("错误"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn slash_completion_and_model_filter() {
        let helper = SiHelper;
        let hist = rustyline::history::MemHistory::new();
        let ctx = Context::new(&hist);
        let (start, cands) = helper.complete("/mo", 3, &ctx).unwrap();
        assert_eq!(start, 0);
        let repls: Vec<String> = cands.into_iter().map(|c| c.replacement).collect();
        assert!(repls.contains(&"/models".to_string()));
        assert!(repls.contains(&"/model".to_string()));
        let (start, cands) = helper.complete("/think ", 7, &ctx).unwrap();
        assert_eq!(start, 7);
        assert_eq!(cands.len(), 2);
        let (_, cands) = helper.complete("hello", 5, &ctx).unwrap();
        assert!(cands.is_empty());
        let row = ModelRow {
            id: "auto/qwen3.8-flash".into(),
            name: "Qwen3.8 Flash".into(),
            bits: "1000k · think".into(),
        };
        assert!(model_matches(&row, &["qwen".into(), "think".into()]));
        assert!(!model_matches(&row, &["claude".into()]));
    }

    #[test]
    fn token_estimation() {
        assert!((est_tokens("") - 0.0).abs() < 1e-9);
        assert!((est_tokens("abcd") - 1.0).abs() < 1e-9);
        assert!((est_tokens("中文") - 2.0).abs() < 1e-9);
        assert!((est_tokens("ab中文") - 2.5).abs() < 1e-9);
    }

    #[test]
    fn write_progress_counts_streamed_content() {
        // 流式参数到达时统计 content 里已收到的行数/字数
        assert_eq!(content_stats("{}"), (0, 0));
        assert_eq!(content_stats(r#"{"path":"a.txt","content":""#), (1, 0));
        assert_eq!(content_stats(r#"{"content":"hello\nworld""#), (2, 11));
        // 转义引号算 1 个字，遇未转义的引号即结束
        assert_eq!(content_stats(r#"{"content":"a\"b","x":1}"#), (1, 3));
        // 真实模型与 json.dumps 会带空格："content": "…"
        assert_eq!(content_stats(r#"{"path": "b", "content": "x\ny"}"#), (2, 3));
        // 值还没到（只有键）时不算一行
        assert_eq!(content_stats(r#"{"content"#), (0, 0));
    }

    #[test]
    fn menu_rows_grows_with_todo_count() {
        // 基础 4 行 + 每条待办一行，且不超过半屏
        assert_eq!(menu_rows(40, 0), 5);
        assert_eq!(menu_rows(40, 3), 7);
        assert_eq!(menu_rows(40, 20), 12);
        assert!(menu_rows(10, 8) <= 6);
    }

    #[test]
    fn todo_done_reports_elapsed_and_work() {
        let _g = serial();
        todos().lock().unwrap().clear();
        todo_start().lock().unwrap().clear();
        todo_work().lock().unwrap().clear();
        take_todo_done();

        dispatch(
            "todo",
            &json!({"items": [{"content": "甲", "status": "in_progress"}]}),
        )
        .unwrap();
        note_tool_work("bash", r#"{"command":"du -sh ~/.cache"}"#, "2.3G");
        // 人在原地停一下，确保耗时 > 0
        std::thread::sleep(Duration::from_millis(20));
        dispatch(
            "todo",
            &json!({"items": [{"content": "甲", "status": "completed"}]}),
        )
        .unwrap();

        // 并行测试会共用全局待办队列，只校验本用例那条
        let ev: Vec<TodoDone> = take_todo_done()
            .into_iter()
            .filter(|e| e.content == "甲")
            .collect();
        assert_eq!(ev.len(), 1);
        assert!(ev[0].secs > 0.0);
        assert_eq!(ev[0].work.len(), 1);
        assert!(ev[0].work[0].contains("du -sh") && ev[0].work[0].contains("2.3G"));

        // 重复提交 completed 不应重复播报
        dispatch(
            "todo",
            &json!({"items": [{"content": "甲", "status": "completed"}]}),
        )
        .unwrap();
        assert!(take_todo_done().is_empty());

        todos().lock().unwrap().clear();
        todo_start().lock().unwrap().clear();
        todo_work().lock().unwrap().clear();
    }

    #[test]
    fn todo_list_tracks_progress() {
        let _g = serial();
        let r = dispatch(
            "todo",
            &json!({"items": [
                {"content": "步骤一", "status": "completed"},
                {"content": "步骤二", "status": "in_progress"},
                {"content": "步骤三", "status": "pending"}
            ]}),
        )
        .unwrap();
        assert!(r.contains("待办进度 1/3"));
        assert!(r.contains("✓ 1. 步骤一"));
        assert!(r.contains("▶ 2. 步骤二"));
        assert!(r.contains("○ 3. 步骤三"));
        todos().lock().unwrap().clear();
    }

    #[test]
    fn pick_asset_prefers_linux() {
        let v = serde_json::json!({
            "tag_name": "v0.3.0",
            "assets": [
                {"name": "si-windows-x86_64.exe", "browser_download_url": "https://gh/x/si-windows-x86_64.exe"},
                {"name": "si-linux-x86_64", "browser_download_url": "https://gh/x/si-linux-x86_64"}
            ]
        });
        let (tag, url) = pick_asset(&v).unwrap();
        assert_eq!(tag, "v0.3.0");
        assert_eq!(url, "https://gh/x/si-linux-x86_64");
        assert_eq!(with_mirror("https://gh-proxy.com/", &url), "https://gh-proxy.com/https://gh/x/si-linux-x86_64");
        assert_eq!(with_mirror("", &url), url);
    }

    #[test]
    fn empty_response_hint_explains_cause() {
        set_lang("zh");
        assert!(empty_hint(Some("length"), 8192).contains("8192"));
        assert!(empty_hint(Some("stop"), 8192).contains("空内容"));
        assert!(empty_hint(None, 4096).contains("4096") == false);
        set_lang("en");
        assert!(empty_hint(Some("length"), 8192).contains("max_tokens=8192"));
        set_lang("zh");
    }

    #[test]
    fn qq_bind_secret_roundtrip() {
        use aes_gcm::aead::{Aead, KeyInit};
        use base64::Engine;
        let eng = base64::engine::general_purpose::STANDARD;
        let key = qq_bind_key().unwrap();
        let kb = eng.decode(&key).unwrap();
        assert_eq!(kb.len(), 32);

        // 服务端格式：base64(IV(12) ‖ ciphertext ‖ tag(16))
        let iv = [7u8; 12];
        let cipher = aes_gcm::Aes256Gcm::new_from_slice(&kb).unwrap();
        let nonce = aes_gcm::Nonce::from(iv);
        let mut blob = iv.to_vec();
        blob.extend(cipher.encrypt(&nonce, b"secret-xyz".as_slice()).unwrap());
        let enc = eng.encode(&blob);

        assert_eq!(qq_decrypt_secret(&enc, &key).unwrap(), "secret-xyz");
        // 换一把密钥就解不开
        assert!(qq_decrypt_secret(&enc, &qq_bind_key().unwrap()).is_err());
        assert!(qq_decrypt_secret("", &key).is_err());
    }

    #[test]
    fn qq_bot_parses_events_and_splits_text() {
        // 群里 @机器人 时 content 前面带 <@!1234>，要去掉
        assert_eq!(qq_clean_text("<@!1234> 磁盘占用多少"), "磁盘占用多少");
        assert_eq!(qq_clean_text("  你好  "), "你好");
        assert_eq!(qq_clean_text("<普通文本>"), "<普通文本>");

        assert_eq!(split_chars("abcdefg", 3), vec!["abc", "def", "g"]);
        assert!(split_chars("", 3).is_empty());
        assert_eq!(split_chars("一二三四五", 2).len(), 3);
    }

    #[test]
    fn gateway_unit_runs_bot_at_boot() {
        let txt = gateway_unit_text(Path::new("/usr/local/bin/si"), "127.0.0.1");
        assert!(txt.contains("ExecStart=/usr/local/bin/si --serve 127.0.0.1"));
        assert!(txt.contains("WantedBy=default.target"));
        assert!(txt.contains("After=network-online.target"));
        assert!(txt.contains("Restart=always"));
        assert!(!txt.contains("napcat"));
    }

    #[test]
    fn gateway_helpers_parse_and_summarize() {
        let _g = serial();
        let m = json!([
            {"type": "text", "data": {"text": "你好"}},
            {"type": "image", "data": {"file": "a.jpg"}},
            {"type": "text", "data": {"text": " 世界"}}
        ]);
        assert_eq!(onebot_text(&m), "你好 世界");
        assert_eq!(onebot_text(&json!("plain")), "plain");
        assert_eq!(onebot_text(&json!(null)), "");

        // 摘要跳过 [exit N] 行
        assert_eq!(summarize_result("bash", "[exit 0]\n2.3G"), "2.3G");
        assert_eq!(summarize_result("bash", "[exit 0]"), "exit 0");
        assert_eq!(summarize_result("bash", "[exit 0]\na\nb\nc"), "a (+2行)");
        assert_eq!(summarize_result("bash", "plain out"), "plain out");

        *todos().lock().unwrap() = vec![
            ("x".into(), "completed".into()),
            ("y".into(), "pending".into()),
        ];
        assert_eq!(summarize_result("todo", ""), "待办 1/2 · ✓ x  ○ y");
        todos().lock().unwrap().clear();
        assert_eq!(summarize_result("todo", ""), "待办已清空");

        assert!(trace_block(&[]).is_empty());
        assert!(trace_block(&["⚙ bash  ls".to_string()]).contains("ls"));
    }

    #[test]
    fn update_helpers_validate_and_format() {
        assert_eq!(fmt_bytes(512), "512 B");
        assert_eq!(fmt_bytes(2048), "2.0 KB");
        assert_eq!(fmt_bytes(3 * 1024 * 1024), "3.00 MB");
        let mut elf = vec![0u8; 4096];
        elf[..4].copy_from_slice(b"\x7fELF");
        let mut mz = vec![0u8; 4096];
        mz[..2].copy_from_slice(b"MZ");
        if cfg!(windows) {
            assert!(looks_like_executable(&mz));
            assert!(!looks_like_executable(&elf));
        } else {
            assert!(looks_like_executable(&elf));
            assert!(!looks_like_executable(&mz));
        }
        assert!(!looks_like_executable(b"\x7fELF"));
        assert!(!looks_like_executable(&[]));
    }

    #[test]
    fn system_prompt_follows_lang() {
        set_lang("zh");
        assert!(system_prompt().contains("用中文回答"));
        assert!(system_msg()["content"].as_str().unwrap().contains("用中文回答"));
        set_lang("en");
        assert!(system_prompt().contains("answer in English"));
        assert!(!system_msg()["content"].as_str().unwrap().contains("用中文回答"));
        set_lang("zh");
    }

    #[test]
    fn session_helpers_count_and_preview() {
        let msgs = vec![
            system_msg(),
            json!({"role": "user", "content": "第一行\n第二行"}),
            json!({"role": "assistant", "content": "ok"}),
            json!({"role": "user", "content": "再来"}),
        ];
        assert_eq!(user_turns(&msgs), 2);
        assert_eq!(session_preview(&msgs), "第一行 第二行");
        assert_eq!(user_turns(&[system_msg()]), 0);
    }

    #[test]
    fn settings_choices_offer_options() {
        let cfg = Config::default();
        let lang = setting_choices(&cfg, "lang");
        assert!(lang.iter().any(|(_, v)| v == "zh"));
        assert!(lang.iter().any(|(_, v)| v == "en"));
        let mt = setting_choices(&cfg, "max_tokens");
        assert!(mt.iter().any(|(_, v)| v == "8192"));
        assert!(mt.iter().any(|(_, v)| v == "__edit__"));
        assert_eq!(setting_choices(&cfg, "show_thinking").len(), 2);
    }

    #[test]
    fn auto_compact_summarizes_old_turns() {
        let mut msgs = vec![system_msg()];
        for i in 1..=6 {
            msgs.push(json!({"role": "user", "content": format!("问题{}", i)}));
            msgs.push(json!({"role": "assistant", "content": format!("回答{}", i)}));
        }
        assert!(compact_messages(&mut msgs));
        let sys = msgs[0]["content"].as_str().unwrap();
        assert!(sys.contains(SUMMARY_MARK.trim()));
        assert!(sys.contains("用户: 问题1"));
        assert_eq!(msgs.iter().filter(|m| m["role"] == "user").count(), COMPACT_KEEP_TURNS);
        // 只剩保留轮数时不再压缩
        assert!(!compact_messages(&mut msgs));
    }
}
