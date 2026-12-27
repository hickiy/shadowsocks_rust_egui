use std::{net::Ipv4Addr, sync::Arc};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};
use tracing::info;

use crate::EngineError;

const PAC_CONTENT_TYPE: &str = "application/x-ns-proxy-autoconfig";

const LOCAL_ADDRESS_FUNCTIONS: &str = r#"
function localIPv4(parts) {
  return parts[0] === 127 || parts[0] === 10 ||
    (parts[0] === 169 && parts[1] === 254) ||
    (parts[0] === 172 && parts[1] >= 16 && parts[1] <= 31) ||
    (parts[0] === 192 && parts[1] === 168);
}
function ipv4Parts(host) {
  var parts = host.split(".");
  if (parts.length !== 4) return null;
  for (var i = 0; i < 4; i++) {
    if (!/^\d{1,3}$/.test(parts[i]) || Number(parts[i]) > 255) return null;
    parts[i] = Number(parts[i]);
  }
  return parts;
}
function localIPv6(host) {
  var zone = host.indexOf("%");
  if (zone !== -1) host = host.substring(0, zone);
  var lastColon = host.lastIndexOf(":");
  var tail = host.substring(lastColon + 1);
  if (tail.indexOf(".") !== -1) {
    var ipv4 = ipv4Parts(tail);
    if (!ipv4) return false;
    host = host.substring(0, lastColon + 1) +
      ((ipv4[0] << 8) | ipv4[1]).toString(16) + ":" +
      ((ipv4[2] << 8) | ipv4[3]).toString(16);
  }
  var halves = host.split("::");
  if (halves.length > 2) return false;
  var left = halves[0] ? halves[0].split(":") : [];
  var right = halves.length === 2 && halves[1] ? halves[1].split(":") : [];
  var missing = 8 - left.length - right.length;
  if ((halves.length === 1 && missing !== 0) ||
      (halves.length === 2 && missing < 1)) return false;
  var words = left;
  while (missing-- > 0) words.push("0");
  words = words.concat(right);
  for (var i = 0; i < words.length; i++) {
    if (!/^[0-9a-f]{1,4}$/.test(words[i])) return false;
    words[i] = parseInt(words[i], 16);
  }
  if ((words[0] & 0xfe00) === 0xfc00 || (words[0] & 0xffc0) === 0xfe80)
    return true;
  for (var j = 0; j < 5; j++) if (words[j] !== 0) return false;
  if (words[5] === 0 && words[6] === 0 && words[7] === 1) return true;
  return words[5] === 0xffff && localIPv4([
    words[6] >> 8, words[6] & 255, words[7] >> 8, words[7] & 255
  ]);
}
function isLocalAddress(host) {
  if (host.charAt(host.length - 1) === ".") host = host.substring(0, host.length - 1);
  if (host === "localhost" || dnsDomainIs(host, ".localhost") ||
      dnsDomainIs(host, ".local")) return true;
  if (host.charAt(0) === "[" && host.charAt(host.length - 1) === "]")
    host = host.substring(1, host.length - 1);
  if (host.indexOf(":") !== -1) return localIPv6(host);
  var ipv4 = ipv4Parts(host);
  return ipv4 ? localIPv4(ipv4) : isPlainHostName(host);
}
"#;

pub fn generate_pac_script(http_port: u16, whitelist: &[String]) -> String {
    let mut conditions = Vec::new();
    for item in whitelist {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        if item.eq_ignore_ascii_case("<local>") {
            conditions.push("isPlainHostName(host)".to_owned());
        } else {
            conditions.push(format!(
                "shExpMatch(host, {})",
                js_string(&item.to_lowercase())
            ));
        }
    }

    let proxy = format!("PROXY 127.0.0.1:{http_port}");
    let mut script = String::from(LOCAL_ADDRESS_FUNCTIONS);
    script.push_str("function FindProxyForURL(url, host) {\n  host = host.toLowerCase();\n  if (isLocalAddress(host)) return \"DIRECT\";\n");
    if !conditions.is_empty() {
        script.push_str(&format!(
            "  if ({}) return \"{proxy}\";\n",
            conditions.join(" || ")
        ));
    }
    script.push_str("  return \"DIRECT\";\n}\n");
    script
}

fn js_string(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len() + 2);
    escaped.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            ch if ch.is_control() => {
                let mut buf = [0u16; 2];
                for unit in ch.encode_utf16(&mut buf) {
                    escaped.push_str(&format!("\\u{unit:04x}"));
                }
            }
            ch => escaped.push(ch),
        }
    }
    escaped.push('"');
    escaped
}

pub struct RunningPacServer {
    port: u16,
    task: JoinHandle<()>,
}

impl RunningPacServer {
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/proxy.pac", self.port)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
        info!(port = self.port, "本地 PAC 服务已停止");
    }
}

pub async fn start_pac_server(script: String) -> Result<RunningPacServer, EngineError> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|err| EngineError::Pac(format!("启动本地 PAC 服务失败: {err}")))?;
    let port = listener
        .local_addr()
        .map_err(|err| EngineError::Pac(format!("获取本地 PAC 服务地址失败: {err}")))?
        .port();
    let body = Arc::new(script);

    let task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let body = Arc::clone(&body);
            tokio::spawn(async move {
                let mut request = [0u8; 1024];
                let _ = stream.read(&mut request).await;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {PAC_CONTENT_TYPE}\r\nCache-Control: no-cache, no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    info!(port, "本地 PAC 服务已启动");
    Ok(RunningPacServer { port, task })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_whitelist_pac_with_rules_proxied_and_direct_fallback() {
        let script = generate_pac_script(
            1080,
            &[
                "*.example.com".to_owned(),
                "GitHub.*.com".to_owned(),
                "example.org".to_owned(),
                "<local>".to_owned(),
            ],
        );
        assert!(script.contains(
            "if (shExpMatch(host, \"*.example.com\") || shExpMatch(host, \"github.*.com\") || shExpMatch(host, \"example.org\") || isPlainHostName(host)) return \"PROXY 127.0.0.1:1080\";"
        ));
        assert!(script.contains("return \"DIRECT\";"));
        assert!(
            script.find("if (isLocalAddress(host))")
                < script.find("return \"PROXY 127.0.0.1:1080\";")
        );
    }

    #[test]
    fn empty_whitelist_connects_directly() {
        let script = generate_pac_script(1080, &[]);
        assert!(!script.contains("PROXY 127.0.0.1:1080"));
        assert!(script.contains("return \"DIRECT\";"));
    }

    #[test]
    fn escapes_whitelist_patterns_in_pac_script() {
        let script = generate_pac_script(1080, &["evil\"; alert(1); //".to_owned()]);
        assert!(script.contains(r#"shExpMatch(host, "evil\"; alert(1); //")"#));
        assert!(!script.contains("host, \"evil\";"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_pac_bypasses_local_addresses_before_matching_whitelist() {
        use std::{ffi::c_void, ptr};

        type CfRef = *const c_void;
        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            fn CFStringCreateWithBytes(
                allocator: CfRef,
                bytes: *const u8,
                len: isize,
                encoding: u32,
                external: bool,
            ) -> CfRef;
            fn CFURLCreateWithString(allocator: CfRef, string: CfRef, base: CfRef) -> CfRef;
            fn CFArrayGetValueAtIndex(array: CfRef, index: isize) -> CfRef;
            fn CFDictionaryGetValue(dictionary: CfRef, key: CfRef) -> CfRef;
            fn CFEqual(a: CfRef, b: CfRef) -> bool;
            fn CFRelease(value: CfRef);
        }
        #[link(name = "CFNetwork", kind = "framework")]
        unsafe extern "C" {
            fn CFNetworkCopyProxiesForAutoConfigurationScript(
                script: CfRef,
                url: CfRef,
                error: *mut CfRef,
            ) -> CfRef;
            static kCFProxyTypeKey: CfRef;
            static kCFProxyTypeHTTP: CfRef;
            static kCFProxyTypeNone: CfRef;
        }

        unsafe fn string(value: &str) -> CfRef {
            unsafe {
                CFStringCreateWithBytes(
                    ptr::null(),
                    value.as_ptr(),
                    value.len() as isize,
                    0x0800_0100,
                    false,
                )
            }
        }

        unsafe {
            for (pattern, cases) in [
                (
                    "GitHub.*.com",
                    &[
                        ("github.foo.com", true),
                        ("GITHUB.bar.com", true),
                        ("github.com", false),
                        ("xgithub.foo.com", false),
                    ][..],
                ),
                (
                    "*",
                    &[
                        ("github.foo.com", true),
                        ("GITHUB.bar.com", true),
                        ("8.8.8.8", true),
                        ("172.15.1.1", true),
                        ("172.32.1.1", true),
                        ("169.255.1.1", true),
                        ("[2001:4860:4860::8888]", true),
                        ("[fec0::1]", true),
                        ("localhost", false),
                        ("printer", false),
                        ("printer.local", false),
                        ("printer.local.", false),
                        ("127.2.3.4", false),
                        ("10.2.3.4", false),
                        ("169.254.1.2", false),
                        ("172.16.0.1", false),
                        ("172.31.255.255", false),
                        ("192.168.1.2", false),
                        ("[::1]", false),
                        ("[0:0:0:0:0:0:0:1]", false),
                        ("[fc00::1]", false),
                        ("[fdff::1]", false),
                        ("[fe80::1]", false),
                        ("[febf::1]", false),
                        ("[::ffff:192.168.1.2]", false),
                    ][..],
                ),
            ] {
                let script = string(&generate_pac_script(1080, &[pattern.to_owned()]));
                assert!(!script.is_null());
                for &(host, proxied) in cases {
                    let url_string = string(&format!("http://{host}/"));
                    let url = CFURLCreateWithString(ptr::null(), url_string, ptr::null());
                    assert!(!url.is_null());
                    let mut error = ptr::null();
                    let proxies =
                        CFNetworkCopyProxiesForAutoConfigurationScript(script, url, &mut error);
                    assert!(
                        error.is_null() && !proxies.is_null(),
                        "PAC evaluation failed for {host}"
                    );
                    let proxy = CFArrayGetValueAtIndex(proxies, 0);
                    let proxy_type = CFDictionaryGetValue(proxy, kCFProxyTypeKey);
                    assert!(
                        CFEqual(
                            proxy_type,
                            if proxied {
                                kCFProxyTypeHTTP
                            } else {
                                kCFProxyTypeNone
                            }
                        ),
                        "unexpected PAC result for {host}"
                    );
                    CFRelease(proxies);
                    CFRelease(url);
                    CFRelease(url_string);
                }
                CFRelease(script);
            }
        }
    }

    #[tokio::test]
    async fn serves_pac_and_releases_port_on_stop() {
        let script = generate_pac_script(1080, &["localhost".to_owned()]);
        let server = start_pac_server(script.clone()).await.unwrap();
        let port = server.port();
        let url = server.url();
        assert_eq!(url, format!("http://127.0.0.1:{port}/proxy.pac"));

        let response = reqwest::get(&url).await.unwrap();
        assert_eq!(response.status().as_u16(), 200);
        assert!(
            response.headers()["content-type"]
                .to_str()
                .unwrap()
                .contains("proxy-autoconfig")
        );
        assert_eq!(response.text().await.unwrap(), script);

        server.stop().await;
        std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
    }
}
