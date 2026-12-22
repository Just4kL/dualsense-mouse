//! Minimal WinHTTP JSON POST client (no external HTTP crate).

use std::ffi::c_void;
use windows_sys::Win32::Foundation::{GetLastError, HANDLE};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
    WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

struct WinHandle(HANDLE);

impl Drop for WinHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn http_err(what: &str, code: u32) -> String {
    format!("{what} (WinHTTP {code})")
}

struct Endpoint {
    secure: bool,
    host: String,
    port: u16,
    path: String,
}

fn parse_endpoint(url: &str, allow_insecure_loopback: bool) -> Result<Endpoint, String> {
    let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("reporter endpoint must be http(s)".into());
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err("invalid reporter endpoint host".into());
    }
    let (host, port) = if let Some((h, p)) = authority.rsplit_once(':') {
        let port: u16 = p.parse().map_err(|_| "invalid reporter endpoint port".to_string())?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), if secure { 443 } else { 80 })
    };
    if host.is_empty()
        || host.len() > 253
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err("invalid reporter endpoint host".into());
    }
    if !secure {
        // Plain HTTP is only allowed for the loopback mock used by QA tests.
        if !allow_insecure_loopback || !(host == "127.0.0.1" || host == "localhost") {
            return Err("insecure reporter endpoint is not allowed".into());
        }
    }
    if !path.starts_with('/') || path.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("invalid reporter endpoint path".into());
    }
    Ok(Endpoint {
        secure,
        host,
        port,
        path: path.to_string(),
    })
}

/// POST `body` with extra headers (already CRLF-terminated) and return
/// `(status_code, response_body)`. Errors never contain headers/tokens.
pub fn post_json(
    url: &str,
    headers: &str,
    body: &[u8],
    allow_insecure_loopback: bool,
) -> Result<(u32, Vec<u8>), String> {
    let ep = parse_endpoint(url, allow_insecure_loopback)?;
    let agent = wide("DualSenseMouse-Reporter/0.1");
    let mut session_raw = unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    };
    if session_raw.is_null() {
        session_raw = unsafe {
            WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            )
        };
    }
    if session_raw.is_null() {
        return Err(http_err("WinHttpOpen failed", unsafe { GetLastError() }));
    }
    let session = WinHandle(session_raw);
    unsafe {
        WinHttpSetTimeouts(session.0, 4000, 5000, 8000, 12000);
    }
    let host_w = wide(&ep.host);
    let connect_raw = unsafe { WinHttpConnect(session.0, host_w.as_ptr(), ep.port, 0) };
    if connect_raw.is_null() {
        return Err(http_err("WinHttpConnect failed", unsafe { GetLastError() }));
    }
    let connect = WinHandle(connect_raw);
    let verb = wide("POST");
    let path_w = wide(&ep.path);
    let flags = if ep.secure { WINHTTP_FLAG_SECURE } else { 0 };
    let request_raw = unsafe {
        WinHttpOpenRequest(
            connect.0,
            verb.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        )
    };
    if request_raw.is_null() {
        return Err(http_err("WinHttpOpenRequest failed", unsafe { GetLastError() }));
    }
    let request = WinHandle(request_raw);
    let headers_w = wide(headers);
    let body_ptr = if body.is_empty() {
        std::ptr::null()
    } else {
        body.as_ptr() as *const c_void
    };
    let sent = unsafe {
        WinHttpSendRequest(
            request.0,
            headers_w.as_ptr(),
            u32::MAX,
            body_ptr,
            body.len() as u32,
            body.len() as u32,
            0,
        )
    };
    if sent == 0 {
        return Err(http_err("WinHttpSendRequest failed", unsafe { GetLastError() }));
    }
    if unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) } == 0 {
        return Err(http_err("WinHttpReceiveResponse failed", unsafe {
            GetLastError()
        }));
    }
    let mut status: u32 = 0;
    let mut len: u32 = 4;
    let mut idx: u32 = 0;
    if unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut len,
            &mut idx,
        )
    } == 0
    {
        return Err(http_err("WinHttpQueryHeaders failed", unsafe {
            GetLastError()
        }));
    }
    const MAX_RESPONSE: usize = 64 * 1024;
    let mut out: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(request.0, &mut avail) } == 0 {
            return Err(http_err("WinHttpQueryDataAvailable failed", unsafe {
                GetLastError()
            }));
        }
        if avail == 0 {
            break;
        }
        let want = (avail as usize).min(buf.len());
        let mut read: u32 = 0;
        if unsafe {
            WinHttpReadData(
                request.0,
                buf.as_mut_ptr() as *mut c_void,
                want as u32,
                &mut read,
            )
        } == 0
        {
            return Err(http_err("WinHttpReadData failed", unsafe { GetLastError() }));
        }
        if read == 0 {
            break;
        }
        if out.len().saturating_add(read as usize) > MAX_RESPONSE {
            break;
        }
        out.extend_from_slice(&buf[..read as usize]);
    }
    Ok((status, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_parser_allows_only_https_or_loopback_http() {
        assert!(parse_endpoint("https://api.github.com/repos/a/b/issues", false).is_ok());
        assert!(parse_endpoint("http://example.com/x", true).is_err());
        assert!(parse_endpoint("http://127.0.0.1:8080/issues", false).is_err());
        assert!(parse_endpoint("http://127.0.0.1:8080/issues", true).is_ok());
        assert!(parse_endpoint("https://user@api.github.com/x", false).is_err());
        assert!(parse_endpoint("file:///etc/passwd", true).is_err());
    }
}
