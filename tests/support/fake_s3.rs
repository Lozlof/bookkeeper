// In-process fake of the S3 subset bk uses (PUT/GET/HEAD/DELETE/ListObjectsV2),
// with a simulated bucket lock on `docs/`. Records every request target.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct State {
    pub objects: BTreeMap<String, (Vec<u8>, Option<String>)>,
    pub requests: Vec<String>,
    /// Simulate a bucket whose lock rule is missing.
    pub unlocked: bool,
}

pub struct FakeS3 {
    pub endpoint: String,
    pub state: Arc<Mutex<State>>,
}

fn query_param(q: &str, name: &str) -> Option<String> {
    q.split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == name).map(|(_, v)| decode(v)))
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(if b[i] == b'+' { b' ' } else { b[i] });
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

impl FakeS3 {
    pub fn start(bucket: &str) -> FakeS3 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let st = state.clone();
        let bucket = bucket.to_string();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut conn) = conn else { continue };
                let mut reader = BufReader::new(conn.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    continue;
                }
                let mut parts = line.split_whitespace();
                let method = parts.next().unwrap_or("").to_string();
                let target = parts.next().unwrap_or("").to_string();
                let mut headers = BTreeMap::new();
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).unwrap();
                    let h = h.trim_end();
                    if h.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
                let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
                let mut body = vec![0u8; len];
                reader.read_exact(&mut body).unwrap();
                let (path, query) = target.split_once('?').unwrap_or((&target, ""));
                let signed = query.contains("X-Amz-Signature=");
                let key = decode(path.trim_start_matches('/').strip_prefix(bucket.as_str()).unwrap_or("").trim_start_matches('/'));
                let mut s = st.lock().unwrap();
                s.requests.push(format!("{method} {target}"));
                let (status, extra, resp): (u16, Vec<(String, String)>, Vec<u8>) = if !signed {
                    (403, vec![], b"<Error><Code>AccessDenied</Code></Error>".to_vec())
                } else {
                    match method.as_str() {
                        "PUT" => {
                            let signed_headers = query_param(query, "X-Amz-SignedHeaders").unwrap_or_default();
                            if headers.contains_key("x-amz-meta-sha256") && !signed_headers.contains("x-amz-meta-sha256") {
                                (403, vec![], b"<Error><Code>SignatureDoesNotMatch</Code></Error>".to_vec())
                            } else if !s.unlocked && key.starts_with("docs/") && s.objects.contains_key(&key) {
                                (409, vec![], b"<Error><Code>ObjectLockedByBucketPolicy</Code></Error>".to_vec())
                            } else {
                                s.objects.insert(key.clone(), (body, headers.get("x-amz-meta-sha256").cloned()));
                                (200, vec![], vec![])
                            }
                        }
                        "HEAD" => match s.objects.get(&key) {
                            Some((b, sha)) => {
                                let mut h = vec![("Content-Length".to_string(), b.len().to_string())];
                                if let Some(x) = sha {
                                    h.push(("x-amz-meta-sha256".into(), x.clone()));
                                }
                                (200, h, vec![])
                            }
                            None => (404, vec![], vec![]),
                        },
                        "GET" if key.is_empty() => {
                            let prefix = query_param(query, "prefix").unwrap_or_default();
                            let mut xml = String::from(
                                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Name>b</Name><Prefix></Prefix><KeyCount>0</KeyCount><MaxKeys>1000</MaxKeys><IsTruncated>false</IsTruncated>",
                            );
                            for (k, (b, _)) in s.objects.iter().filter(|(k, _)| k.starts_with(&prefix)) {
                                xml.push_str(&format!("<Contents><Key>{k}</Key><LastModified>2026-01-01T00:00:00.000Z</LastModified><ETag>\"x\"</ETag><Size>{}</Size><StorageClass>STANDARD</StorageClass></Contents>", b.len()));
                            }
                            xml.push_str("</ListBucketResult>");
                            (200, vec![], xml.into_bytes())
                        }
                        "GET" => match s.objects.get(&key) {
                            Some((b, _)) => (200, vec![], b.clone()),
                            None => (404, vec![], b"<Error><Code>NoSuchKey</Code></Error>".to_vec()),
                        },
                        "DELETE" => {
                            if !s.unlocked && key.starts_with("docs/") && s.objects.contains_key(&key) {
                                (403, vec![], b"<Error><Code>AccessDenied</Code><Message>locked</Message></Error>".to_vec())
                            } else {
                                s.objects.remove(&key);
                                (204, vec![], vec![])
                            }
                        }
                        _ => (400, vec![], vec![]),
                    }
                };
                drop(s);
                let mut out = format!("HTTP/1.1 {status} X\r\nConnection: close\r\n");
                let has_len = extra.iter().any(|(k, _)| k == "Content-Length");
                for (k, v) in &extra {
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                if !has_len {
                    out.push_str(&format!("Content-Length: {}\r\n", resp.len()));
                }
                out.push_str("\r\n");
                let _ = conn.write_all(out.as_bytes());
                if method != "HEAD" {
                    let _ = conn.write_all(&resp);
                }
                let _ = conn.flush();
            }
        });
        FakeS3 { endpoint, state }
    }
}
