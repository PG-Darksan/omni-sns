#![cfg(windows)]

use std::ptr::copy_nonoverlapping;
use std::sync::Arc;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    GetAvailableCoreWebView2BrowserVersionString, ICoreWebView2, ICoreWebView2Controller,
    ICoreWebView2Settings2, ICoreWebView2_13, ICoreWebView2_15, ICoreWebView2_8,
    ICoreWebView2Profile2, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
    COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN, COREWEBVIEW2_WEB_ERROR_STATUS,
    COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED,
    COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS,
    COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED,
    COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET,
    COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED,
    COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE,
    COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED,
    COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED,
    COREWEBVIEW2_WEB_ERROR_STATUS_REDIRECT_FAILED,
    COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE,
    COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT,
    COREWEBVIEW2_WEB_ERROR_STATUS_UNEXPECTED_ERROR,
    COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED,
    COREWEBVIEW2_WEB_ERROR_STATUS_VALID_PROXY_AUTHENTICATION_REQUIRED,
};
use webview2_com::{
    take_pwstr, AcceleratorKeyPressedEventHandler, CallDevToolsProtocolMethodCompletedHandler,
    ClearBrowsingDataCompletedHandler, ExecuteScriptCompletedHandler, FaviconChangedEventHandler,
    HistoryChangedEventHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
    SourceChangedEventHandler, WebMessageReceivedEventHandler, ZoomFactorChangedEventHandler,
};
use windows::Win32::Foundation::{GlobalFree, LocalFree, FALSE, HANDLE, HGLOBAL, HLOCAL, HWND};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    SetWindowPos, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE,
    SW_SHOWNORMAL,
};
use windows_core::{BOOL, Interface, HSTRING, PCWSTR, PWSTR};

use crate::url_utils::{
    canonical_external_http_url, detect_platform_service_from_url, is_safe_favicon_url,
    is_same_site_url,
};

fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    if bytes.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        let hi = match bytes[i] {
            b'0'..=b'9' => bytes[i] - b'0',
            b'a'..=b'f' => bytes[i] - b'a' + 10,
            b'A'..=b'F' => bytes[i] - b'A' + 10,
            _ => return None,
        };
        let lo = match bytes[i + 1] {
            b'0'..=b'9' => bytes[i + 1] - b'0',
            b'a'..=b'f' => bytes[i + 1] - b'a' + 10,
            b'A'..=b'F' => bytes[i + 1] - b'A' + 10,
            _ => return None,
        };
        out.push((hi << 4) | lo);
        i += 2;
    }
    Some(out)
}

/// Windows DPAPI（現在ログイン中の Windows ユーザー専用鍵）で機密トークンを暗号化する。
pub fn dpapi_protect_secret(plaintext: &str) -> Option<String> {
    if plaintext.is_empty() {
        return Some(String::new());
    }
    let mut input = plaintext.as_bytes().to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(input.len()).ok()?,
        pbData: input.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok.is_err() || out_blob.pbData.is_null() || out_blob.cbData == 0 {
        return None;
    }
    let encrypted = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let hex = encode_hex_lower(slice);
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut std::ffi::c_void)));
        hex
    };
    Some(format!("dpapi:v1:{encrypted}"))
}

/// Windows DPAPI で暗号化されたトークンを復号する。
pub fn dpapi_unprotect_secret(encoded: &str) -> Option<String> {
    let hex = encoded.trim().strip_prefix("dpapi:v1:")?;
    let mut raw = decode_hex(hex)?;
    if raw.is_empty() {
        return None;
    }
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(raw.len()).ok()?,
        pbData: raw.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok.is_err() || out_blob.pbData.is_null() {
        return None;
    }
    let decrypted = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let s = String::from_utf8(slice.to_vec()).ok();
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as *mut std::ffi::c_void)));
        s
    };
    decrypted
}

fn has_crlf_or_nul(s: &str) -> bool {
    s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

/// WinHTTP を使って HTTPS JSON リクエスト（GET / POST / PATCH）を実行する。
pub fn winhttp_json_request(
    method: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Result<(u16, String), String> {
    if method.is_empty()
        || host.is_empty()
        || path.is_empty()
        || has_crlf_or_nul(method)
        || has_crlf_or_nul(host)
        || has_crlf_or_nul(path)
        || method.bytes().any(|b| !b.is_ascii_alphabetic())
        || host.bytes().any(|b| b.is_ascii_whitespace())
        || path.bytes().any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err("不正な HTTPS リクエストパラメータです".to_string());
    }

    let ua = HSTRING::from("MultiDock/1.8");
    let host_h = HSTRING::from(host);
    let method_h = HSTRING::from(method);
    let path_h = HSTRING::from(path);

    let mut header_str = String::new();
    for (k, v) in headers {
        if k.is_empty()
            || has_crlf_or_nul(k)
            || has_crlf_or_nul(v)
            || k.bytes().any(|b| b <= 0x20 || b >= 0x7F || b == b':')
            || v.bytes().any(|b| b < 0x20 || b == 0x7F)
        {
            return Err("不正な HTTP ヘッダーが含まれています".to_string());
        }
        header_str.push_str(k);
        header_str.push_str(": ");
        header_str.push_str(v);
        header_str.push_str("\r\n");
    }
    let header_wide: Vec<u16> = header_str.encode_utf16().collect();
    let body_bytes = body.map(|b| b.as_bytes()).unwrap_or(&[]);
    let body_len = u32::try_from(body_bytes.len())
        .map_err(|_| "送信データサイズが大きすぎます".to_string())?;

    unsafe {
        let session = WinHttpOpen(
            &ua,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("WinHttpOpen に失敗しました".to_string());
        }
        let _ = WinHttpSetTimeouts(session, 8000, 8000, 10000, 15000);

        let connect = WinHttpConnect(session, &host_h, 443, 0);
        if connect.is_null() {
            let _ = WinHttpCloseHandle(session);
            return Err("WinHttpConnect に失敗しました".to_string());
        }

        let req = WinHttpOpenRequest(
            connect,
            &method_h,
            &path_h,
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if req.is_null() {
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err("WinHttpOpenRequest に失敗しました".to_string());
        }

        let redirect_policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        if WinHttpSetOption(
            Some(req),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&redirect_policy.to_ne_bytes()),
        )
        .is_err()
        {
            let _ = WinHttpCloseHandle(req);
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err("WinHttpSetOption に失敗しました".to_string());
        }

        let headers_opt = if header_wide.is_empty() {
            None
        } else {
            Some(header_wide.as_slice())
        };
        let opt_ptr = if body_bytes.is_empty() {
            None
        } else {
            Some(body_bytes.as_ptr() as *const std::ffi::c_void)
        };

        let send_res = WinHttpSendRequest(req, headers_opt, opt_ptr, body_len, body_len, 0);
        if send_res.is_err() {
            let _ = WinHttpCloseHandle(req);
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err("HTTPS 送信に失敗しました（ネットワーク接続を確認してください）".to_string());
        }

        if WinHttpReceiveResponse(req, std::ptr::null_mut()).is_err() {
            let _ = WinHttpCloseHandle(req);
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err("HTTPS 応答の受信に失敗しました".to_string());
        }

        let mut status_code: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let mut header_idx: u32 = 0;
        let _ = WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut std::ffi::c_void),
            &mut status_len,
            &mut header_idx,
        );

        const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
        let mut response_bytes: Vec<u8> = Vec::new();
        let mut read_err: Option<String> = None;
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req, &mut avail).is_err() {
                read_err = Some("HTTPS 応答の読み取り中に接続が中断されました".to_string());
                break;
            }
            if avail == 0 {
                break;
            }
            let chunk_size = avail.min(65536) as usize;
            let mut buf = vec![0u8; chunk_size];
            let mut read: u32 = 0;
            if WinHttpReadData(
                req,
                buf.as_mut_ptr() as *mut std::ffi::c_void,
                chunk_size as u32,
                &mut read,
            )
            .is_err()
            {
                read_err = Some("HTTPS 応答の受信中にエラーが発生しました".to_string());
                break;
            }
            if read == 0 {
                break;
            }
            if response_bytes.len().saturating_add(read as usize) > MAX_RESPONSE_BYTES {
                read_err = Some("HTTPS 応答サイズが上限を超えました".to_string());
                break;
            }
            response_bytes.extend_from_slice(&buf[..read as usize]);
        }

        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(connect);
        let _ = WinHttpCloseHandle(session);

        if let Some(err) = read_err {
            return Err(err);
        }

        let text = String::from_utf8_lossy(&response_bytes).to_string();
        Ok((status_code as u16, text))
    }
}

/// WinHTTP を使って任意の HTTP(S) URL へ GET / POST リクエストを送り、生バイト列を返す（Jev API / アイコン取得用）。
pub fn winhttp_request_bytes(
    method: &str,
    url_str: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    timeout_ms: i32,
) -> Result<(u16, Vec<u8>), String> {
    let parsed = url::Url::parse(url_str).map_err(|e| format!("URL解析エラー: {e}"))?;
    let is_https = parsed.scheme() == "https";
    if !is_https && parsed.scheme() != "http" {
        return Err("HTTP(S) 以外のスキームは使用できません".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "ホスト名が空です".to_string())?;
    let port = parsed.port_or_known_default().unwrap_or(if is_https { 443 } else { 80 });
    let mut path_and_query = parsed.path().to_string();
    if path_and_query.is_empty() {
        path_and_query.push('/');
    }
    if let Some(q) = parsed.query() {
        path_and_query.push('?');
        path_and_query.push_str(q);
    }

    let ua = HSTRING::from("MultiDock/1.8");
    let host_h = HSTRING::from(host);
    let method_h = HSTRING::from(method);
    let path_h = HSTRING::from(path_and_query.as_str());

    let mut header_str = String::new();
    let mut has_auth_header = false;
    for (k, v) in headers {
        if k.is_empty()
            || has_crlf_or_nul(k)
            || has_crlf_or_nul(v)
            || k.bytes().any(|b| b <= 0x20 || b >= 0x7F || b == b':')
            || v.bytes().any(|b| b < 0x20 || b == 0x7F)
        {
            return Err("不正な HTTP ヘッダーが含まれています".to_string());
        }
        if k.eq_ignore_ascii_case("authorization") {
            has_auth_header = true;
        }
        header_str.push_str(k);
        header_str.push_str(": ");
        header_str.push_str(v);
        header_str.push_str("\r\n");
    }
    let header_wide: Vec<u16> = header_str.encode_utf16().collect();
    let body_bytes = body.unwrap_or(&[]);
    let tmo = timeout_ms.clamp(2000, 60000);

    unsafe {
        let session = WinHttpOpen(
            &ua,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("WinHttpOpen に失敗しました".to_string());
        }
        let _ = WinHttpSetTimeouts(session, tmo, tmo, tmo, tmo);

        let connect = WinHttpConnect(session, &host_h, port, 0);
        if connect.is_null() {
            let _ = WinHttpCloseHandle(session);
            return Err("WinHttpConnect に失敗しました".to_string());
        }

        let flags = if is_https {
            WINHTTP_FLAG_SECURE
        } else {
            windows::Win32::Networking::WinHttp::WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let req = WinHttpOpenRequest(
            connect,
            &method_h,
            &path_h,
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if req.is_null() {
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err("WinHttpOpenRequest に失敗しました".to_string());
        }

        // リダイレクトによる内部ネットワーク遷移（SSRF）や Authorization 漏洩を防ぐため自動追従を無効化
        let _ = has_auth_header;
        {
            let redirect_policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
            if WinHttpSetOption(
                Some(req),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&redirect_policy.to_ne_bytes()),
            )
            .is_err()
            {
                let _ = WinHttpCloseHandle(req);
                let _ = WinHttpCloseHandle(connect);
                let _ = WinHttpCloseHandle(session);
                return Err("WinHttpSetOption に失敗しました".to_string());
            }
        }

        let headers_opt = if header_wide.is_empty() {
            None
        } else {
            Some(header_wide.as_slice())
        };
        let opt_ptr = if body_bytes.is_empty() {
            None
        } else {
            Some(body_bytes.as_ptr() as *const std::ffi::c_void)
        };
        let body_len = body_bytes.len() as u32;

        if WinHttpSendRequest(req, headers_opt, opt_ptr, body_len, body_len, 0).is_err() {
            let _ = WinHttpCloseHandle(req);
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err("HTTP 送信に失敗しました".to_string());
        }

        if WinHttpReceiveResponse(req, std::ptr::null_mut()).is_err() {
            let _ = WinHttpCloseHandle(req);
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err("HTTP 応答の受信に失敗しました".to_string());
        }

        let mut status_code: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let mut header_idx: u32 = 0;
        let _ = WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut std::ffi::c_void),
            &mut status_len,
            &mut header_idx,
        );

        let mut response_bytes: Vec<u8> = Vec::new();
        let mut read_err: Option<String> = None;
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(req, &mut avail).is_err() {
                read_err = Some("HTTP 応答データの確認に失敗しました".to_string());
                break;
            }
            if avail == 0 {
                break;
            }
            let chunk_size = avail.min(65536) as usize;
            let mut buf = vec![0u8; chunk_size];
            let mut read: u32 = 0;
            if WinHttpReadData(
                req,
                buf.as_mut_ptr() as *mut std::ffi::c_void,
                chunk_size as u32,
                &mut read,
            )
            .is_err()
            {
                read_err = Some("HTTP 応答の読み込みに失敗しました".to_string());
                break;
            }
            if read == 0 {
                break;
            }
            if response_bytes.len().saturating_add(read as usize) > 4 * 1024 * 1024 {
                read_err = Some("HTTP 応答サイズが上限 (4MB) を超えました".to_string());
                break;
            }
            response_bytes.extend_from_slice(&buf[..read as usize]);
        }

        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(connect);
        let _ = WinHttpCloseHandle(session);

        if let Some(err) = read_err {
            return Err(err);
        }

        Ok((status_code as u16, response_bytes))
    }
}

/// インストール済み WebView2 Runtime のバージョン（例: "136.0.3240.76"）を取得する。
pub fn get_webview2_version() -> String {
    let mut version_pwstr = PWSTR::null();
    let res = unsafe {
        GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version_pwstr)
    };
    if res.is_ok() {
        let raw = take_pwstr(version_pwstr);
        // 末尾にチャネル名等が付く場合は先頭トークンだけ取り出す
        let token = raw.split_whitespace().next().unwrap_or("").trim();
        if !token.is_empty() {
            return token.to_string();
        }
    }
    "136.0.0.0".to_string()
}

/// テキストを Windows クリップボード（UTF-16 / CF_UNICODETEXT）へコピーする。
pub fn copy_text_to_clipboard(text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();

        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) {
            let ptr = GlobalLock(hmem);
            if !ptr.is_null() {
                copy_nonoverlapping(wide.as_ptr(), ptr as *mut u16, wide.len());
                let _ = GlobalUnlock(hmem);
                // SetClipboardData 成功時のみ OS が所有権を引き取る。失敗時は自分で解放する。
                if SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hmem.0))).is_err() {
                    let _ = GlobalFree(Some(hmem));
                }
            } else {
                let h: HGLOBAL = hmem;
                let _ = GlobalFree(Some(h));
            }
        }

        let _ = CloseClipboard();
    }
}

/// 安全な http/https URL のみを Windows 既定ブラウザで開く。
pub fn open_external_url(url: &str) {
    let Some(canonical) = canonical_external_http_url(url) else {
        return;
    };
    let verb = HSTRING::from("open");
    let target = HSTRING::from(canonical);
    unsafe {
        ShellExecuteW(
            None,
            &verb,
            &target,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// 子WebViewのWin32コンテナウィンドウをZオーダー最前面に配置する。
pub fn bring_controller_to_top(controller: &ICoreWebView2Controller) {
    unsafe {
        let mut parent = HWND::default();
        if controller.ParentWindow(&mut parent).is_ok() && !parent.0.is_null() {
            let _ = SetWindowPos(
                parent,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOOWNERZORDER | SWP_NOSIZE,
            );
        }
    }
}

pub fn set_muted(controller: &ICoreWebView2Controller, muted: bool) {
    unsafe {
        if let Ok(wv) = controller.CoreWebView2() {
            if let Ok(wv8) = wv.cast::<ICoreWebView2_8>() {
                let _ = wv8.SetIsMuted(muted);
            }
        }
    }
}

pub fn set_zoom_factor(controller: &ICoreWebView2Controller, zoom: f64) {
    unsafe {
        let _ = controller.SetZoomFactor(zoom);
    }
}

pub fn go_back(controller: &ICoreWebView2Controller) {
    unsafe {
        if let Ok(wv) = controller.CoreWebView2() {
            let mut can = FALSE;
            if wv.CanGoBack(&mut can).is_ok() && can.as_bool() {
                let _ = wv.GoBack();
            }
        }
    }
}

pub fn go_forward(controller: &ICoreWebView2Controller) {
    unsafe {
        if let Ok(wv) = controller.CoreWebView2() {
            let mut can = FALSE;
            if wv.CanGoForward(&mut can).is_ok() && can.as_bool() {
                let _ = wv.GoForward();
            }
        }
    }
}

pub fn reload(controller: &ICoreWebView2Controller, hard: bool) {
    unsafe {
        if let Ok(wv) = controller.CoreWebView2() {
            if hard {
                let method = HSTRING::from("Page.reload");
                let params = HSTRING::from("{\"ignoreCache\":true}");
                let handler =
                    CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
                if wv
                    .CallDevToolsProtocolMethod(&method, &params, &handler)
                    .is_err()
                {
                    let _ = wv.Reload();
                }
            } else {
                let _ = wv.Reload();
            }
        }
    }
}

pub fn navigate(controller: &ICoreWebView2Controller, url: &str) {
    unsafe {
        if let Ok(wv) = controller.CoreWebView2() {
            let target = HSTRING::from(url);
            let _ = wv.Navigate(&target);
        }
    }
}

pub fn set_user_agent_and_reload(controller: &ICoreWebView2Controller, ua: &str) {
    unsafe {
        if let Ok(wv) = controller.CoreWebView2() {
            if let Ok(settings) = wv.Settings() {
                if let Ok(settings2) = settings.cast::<ICoreWebView2Settings2>() {
                    let ua_h = HSTRING::from(ua);
                    let _ = settings2.SetUserAgent(&ua_h);
                }
            }
        }
    }
    reload(controller, true);
}

pub fn open_devtools(controller: &ICoreWebView2Controller) {
    unsafe {
        if let Ok(wv) = controller.CoreWebView2() {
            if let Ok(settings) = wv.Settings() {
                let _ = settings.SetAreDevToolsEnabled(true);
            }
            let _ = wv.OpenDevToolsWindow();
        }
    }
}

pub fn clear_browsing_data_and_navigate(controller: &ICoreWebView2Controller, home_url: String) {
    unsafe {
        if let Ok(wv) = controller.CoreWebView2() {
            let wv_clone = wv.clone();
            if let Ok(wv13) = wv.cast::<ICoreWebView2_13>() {
                if let Ok(profile) = wv13.Profile() {
                    if let Ok(profile2) = profile.cast::<ICoreWebView2Profile2>() {
                        let home_url_cb = home_url.clone();
                        let handler = ClearBrowsingDataCompletedHandler::create(Box::new(
                            move |_err| {
                                let target = HSTRING::from(home_url_cb.as_str());
                                let _ = wv_clone.Navigate(&target);
                                Ok(())
                            },
                        ));
                        if profile2.ClearBrowsingDataAll(&handler).is_ok() {
                            return;
                        }
                    }
                }
            }
            let target = HSTRING::from(home_url.as_str());
            let _ = wv.Navigate(&target);
        }
    }
}

/// CDP `Input.dispatchMouseEvent` で指定 DIP 座標（ZoomFactor 補正済み CSS 座標）に
/// Ctrl+左クリック（modifiers: 2）を送信する。
/// カーソル移動や OS の Ctrl キー状態を汚さずに、ジェスチャー開始位置のリンクを別タブで開ける。
pub fn dispatch_ctrl_click(
    controller: &ICoreWebView2Controller,
    dip_x: f64,
    dip_y: f64,
) {
    if !dip_x.is_finite() || !dip_y.is_finite() {
        return;
    }
    unsafe {
        let mut zoom = 1.0_f64;
        let _ = controller.ZoomFactor(&mut zoom);
        let z = if zoom.is_finite() && zoom > 0.05 {
            zoom
        } else {
            1.0
        };
        let x = (dip_x / z).max(0.0);
        let y = (dip_y / z).max(0.0);
        let Ok(wv) = controller.CoreWebView2() else {
            return;
        };
        let method = HSTRING::from("Input.dispatchMouseEvent");
        let move_params = HSTRING::from(format!(
            "{{\"type\":\"mouseMoved\",\"x\":{x:.1},\"y\":{y:.1},\"modifiers\":2,\"pointerType\":\"mouse\"}}"
        ));
        let down_params = HSTRING::from(format!(
            "{{\"type\":\"mousePressed\",\"x\":{x:.1},\"y\":{y:.1},\"button\":\"left\",\"buttons\":1,\"clickCount\":1,\"modifiers\":2,\"pointerType\":\"mouse\"}}"
        ));
        let up_params = HSTRING::from(format!(
            "{{\"type\":\"mouseReleased\",\"x\":{x:.1},\"y\":{y:.1},\"button\":\"left\",\"buttons\":0,\"clickCount\":1,\"modifiers\":2,\"pointerType\":\"mouse\"}}"
        ));

        let wv_for_down = wv.clone();
        let method_down = method.clone();
        let move_handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
            move |_, _| {
                let wv_for_up = wv_for_down.clone();
                let method_up = method_down.clone();
                let up_params_c = up_params.clone();
                let down_handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                    move |_, _| {
                        let up_handler = CallDevToolsProtocolMethodCompletedHandler::create(
                            Box::new(|_, _| Ok(())),
                        );
                        let _ = wv_for_up.CallDevToolsProtocolMethod(
                            &method_up,
                            &up_params_c,
                            &up_handler,
                        );
                        Ok(())
                    },
                ));
                let _ = wv_for_down.CallDevToolsProtocolMethod(
                    &method_down,
                    &down_params,
                    &down_handler,
                );
                Ok(())
            },
        ));
        let _ = wv.CallDevToolsProtocolMethod(&method, &move_params, &move_handler);
    }
}

/// CDP `Input.dispatchMouseEvent` (mouseWheel) で指定 DIP 座標（ZoomFactor 補正済み CSS 座標）下の要素を滑らかにスクロールする。
/// メインページだけでなく X / Discord / Instagram 等の内側スクロール領域にも自然に効く。
pub fn dispatch_wheel_scroll(
    controller: &ICoreWebView2Controller,
    dip_x: f64,
    dip_y: f64,
    delta_x: f64,
    delta_y: f64,
) {
    if !delta_x.is_finite() || !delta_y.is_finite() {
        return;
    }
    unsafe {
        let mut zoom = 1.0_f64;
        let _ = controller.ZoomFactor(&mut zoom);
        let z = if zoom.is_finite() && zoom > 0.05 {
            zoom
        } else {
            1.0
        };
        let x = (dip_x / z).max(0.0);
        let y = (dip_y / z).max(0.0);
        let params = format!(
            "{{\"type\":\"mouseWheel\",\"x\":{x:.1},\"y\":{y:.1},\"deltaX\":{delta_x:.2},\"deltaY\":{delta_y:.2}}}"
        );
        if let Ok(wv) = controller.CoreWebView2() {
            let method = HSTRING::from("Input.dispatchMouseEvent");
            let params_h = HSTRING::from(params.as_str());
            let handler =
                CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
            let _ = wv.CallDevToolsProtocolMethod(&method, &params_h, &handler);
        }
    }
}

/// ページ最上部または最下部へスクロールする（内側スクロールコンテナ対応 — HisatorNotebook page_scroll_js 準拠）。
pub fn scroll_to_edge(controller: &ICoreWebView2Controller, to_top: bool) {
    let target = if to_top { "0" } else { "el.scrollHeight" };
    let inner_target = if to_top { "0" } else { "b.scrollHeight" };
    let js = format!(
        "(function(){{\
        function inner(){{var best=null,bs=0;\
          var all=document.querySelectorAll('div,main,section,article,ul');\
          for(var i=0;i<all.length&&i<3000;i++){{var e=all[i],st;\
            try{{st=getComputedStyle(e);}}catch(x){{continue;}}\
            if(!st||(st.overflowY!=='auto'&&st.overflowY!=='scroll'))continue;\
            var d=e.scrollHeight-e.clientHeight;\
            if(d>bs&&d>40&&e.clientHeight>120){{bs=d;best=e;}}}}\
          return best;}}\
        function go(el,t){{try{{el.scrollTo({{top:t,behavior:'smooth'}});}}catch(x){{el.scrollTop=t;}}}}\
        var el=document.scrollingElement||document.documentElement||document.body;\
        var before=Math.round(el.scrollTop||window.scrollY||0);\
        go(el,{target});\
        setTimeout(function(){{\
          var after=Math.round(el.scrollTop||window.scrollY||0);\
          if(after===before){{var b=inner();if(b)go(b,{inner_target});}}\
        }},40);\
        }})();"
    );
    unsafe {
        if let Ok(wv) = controller.CoreWebView2() {
            let js_h = HSTRING::from(js.as_str());
            let handler = ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
            let _ = wv.ExecuteScript(&js_h, &handler);
        }
    }
}

pub struct TabWebviewCallbacks {
    pub on_navigation_starting: Arc<dyn Fn() + Send + Sync>,
    pub on_navigation_completed: Arc<dyn Fn(bool, Option<String>, String, bool, bool) + Send + Sync>,
    pub on_nav_flags_changed: Arc<dyn Fn(String, bool, bool) + Send + Sync>,
    pub on_favicon_changed: Arc<dyn Fn(String) + Send + Sync>,
    pub on_zoom_factor_changed: Arc<dyn Fn(f64) + Send + Sync>,
    pub on_shortcut: Arc<dyn Fn(&'static str, Option<usize>) + Send + Sync>,
    pub on_follow_detected: Arc<dyn Fn(Option<String>) + Send + Sync>,
    pub on_unfollow_detected: Arc<dyn Fn(Option<String>) + Send + Sync>,
    pub on_account_identity: Arc<dyn Fn(Option<String>, String, Option<u32>, Option<u32>) + Send + Sync>,
    /// 新規タブ要求（第2引数 true の場合は開いた直後にそのタブへ切り替える）
    pub on_open_new_tab: Arc<dyn Fn(String, bool) + Send + Sync>,
    pub on_jev_message: Arc<dyn Fn(String) + Send + Sync>,
    pub on_account_filter_message: Arc<dyn Fn(String) + Send + Sync>,
    /// フォロー履歴同期（verified_source_url, raw_json_msg）
    pub on_follow_history_message: Arc<dyn Fn(String, String) + Send + Sync>,
    /// JS 側タイトル／未読同期（title, unread_override, cleared, raw_unread）
    pub on_title_sync: Arc<dyn Fn(String, Option<u32>, bool, u32) + Send + Sync>,
}

/// WebView 単位で予測不能な認証トークン（128bit 相当）を生成する。
/// 注入スクリプトのクロージャ内にのみ保持し、任意ページからの WebMessage 偽装を防ぐ。
pub fn generate_bridge_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);

    let mut h1 = RandomState::new().build_hasher();
    h1.write_u64(nanos);
    h1.write_u64(seq);
    let a = h1.finish();

    let mut h2 = RandomState::new().build_hasher();
    h2.write_u64(a.rotate_left(17));
    h2.write_u64(seq ^ 0x9E37_79B9_7F4A_7C15);
    let b = h2.finish();

    format!("{a:016x}{b:016x}")
}

pub fn build_follow_tracker_js(bridge_token: &str) -> String {
    FOLLOW_TRACKER_JS.replace("__OMNI_BRIDGE_TOKEN__", bridge_token)
}

pub fn build_profile_stats_js(bridge_token: &str) -> String {
    PROFILE_STATS_JS.replace("__OMNI_BRIDGE_TOKEN__", bridge_token)
}

pub fn build_long_press_new_tab_js(bridge_token: &str) -> String {
    LONG_PRESS_NEW_TAB_JS.replace("__OMNI_BRIDGE_TOKEN__", bridge_token)
}

pub fn build_jev_filter_js(bridge_token: &str) -> String {
    JEV_FILTER_JS.replace("__OMNI_BRIDGE_TOKEN__", bridge_token)
}

pub fn build_unread_sync_js(bridge_token: &str) -> String {
    UNREAD_SYNC_JS.replace("__OMNI_BRIDGE_TOKEN__", bridge_token)
}

/// Instagram 等の SPA で通知／DM を開いた後も document.title の "(1)" バッジが残留する不具合を防ぎ、
/// タイトル変更と実際の DOM 未読状態をホストへ確実に同期する軽量スクリプト。
const UNREAD_SYNC_JS: &str = r#"(function() {
  try { if (window.top && window !== window.top) return; } catch (_) { return; }
  if (window.__omniUnreadSyncInstalled) return;
  window.__omniUnreadSyncInstalled = true;

  var __OMNI_TOKEN__ = "__OMNI_BRIDGE_TOKEN__";
  var __omniPostMessage = (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function')
    ? window.chrome.webview.postMessage.bind(window.chrome.webview)
    : null;

  var host = '';
  try { host = String(location.hostname || '').toLowerCase(); } catch (_) {}
  function matchesHost(domain) { return host === domain || host.slice(-domain.length - 1) === '.' + domain; }

  var LEADING_BRACKET_RE = /^\s*(?:[•●🔴]\s*)?[(\[]\s*(\d+)\+?\s*[)\]]/;
  var KEYWORD_INLINE_RE = /(?:受信トレイ|受信箱|未読|通知|メッセージ|\b(?:inbox|messages|notifications?|unread|direct))\s*[(\[](\d{1,3})\+?[)\]]/i;
  var LEADING_DOT_RE = /^\s*[•●🔴]/;
  var STRIP_PREFIX_RE = /^\s*(?:(?:[•●🔴]\s*)?[(\[]\s*\d+\+?\s*[)\]]\s*|[•●🔴]\s*)/;
  var OPENED_NOTIF_PATH_RE = /^\/(?:direct\/t\/|notifications?(?:\/|$)|activity(?:\/|$)|messages\/[^/?#]+|t\/[^/?#]+)/i;
  var NOTIF_HREF_RE = /(?:\/direct\/|\/notifications|\/activity|\/messages|\/chat|\/inbox)/i;
  var NOTIF_LABEL_RE = /(?:通知|お知らせ|アクティビティ|メッセージ|チャット|受信箱|受信トレイ|notifications?|activity|messages?|direct|inbox|\bdm\b)/i;
  var ARIA_UNREAD_NUM_RE = /(?:(?:未読|新しい通知|新しいメッセージ|unread|new\s+(?:message|notification)s?)[^0-9]{0,10}(\d{1,3})|(\d{1,3})\s*(?:件の未読|件の新しい|unread|new\s+(?:message|notification)))/i;
  var ARIA_UNREAD_FLAG_RE = /(?:未読|新しい通知|新しいメッセージ|unread|new\s+(?:message|notification)s?)/i;

  function parseTitleUnread(title) {
    if (!title) return 0;
    var m1 = title.match(LEADING_BRACKET_RE);
    if (m1) return Math.min(999, parseInt(m1[1], 10) || 0);
    var m2 = title.match(KEYWORD_INLINE_RE);
    if (m2) return Math.min(999, parseInt(m2[1], 10) || 0);
    if (LEADING_DOT_RE.test(title)) return 1;
    return 0;
  }

  function stripLeadingUnread(title) {
    if (!title) return '';
    var stripped = title.replace(STRIP_PREFIX_RE, '').trim();
    return stripped || title;
  }

  function isRedDotStyle(el) {
    try {
      var st = window.getComputedStyle(el);
      if (!st || st.display === 'none' || st.visibility === 'hidden' || parseFloat(st.opacity || '1') < 0.1) return false;
      var bg = st.backgroundColor || '';
      var m = bg.match(/rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)(?:\s*,\s*([\d.]+))?\s*\)/i);
      if (!m) return false;
      var r = parseInt(m[1], 10), g = parseInt(m[2], 10), b = parseInt(m[3], 10);
      var a = m[4] !== undefined ? parseFloat(m[4]) : 1;
      return a > 0.2 && r >= 185 && g <= 95 && b <= 115;
    } catch (_) {
      return false;
    }
  }

  function inspectNavItemUnread(el) {
    if (!el) return 0;
    var count = 0;
    try {
      var label = ((el.getAttribute('aria-label') || '') + ' ' + (el.getAttribute('title') || '')).trim();
      if (label) {
        var nm = label.match(ARIA_UNREAD_NUM_RE);
        if (nm) {
          var parsed = parseInt(nm[1] || nm[2] || '0', 10) || 0;
          if (parsed > count) count = parsed;
        } else if (ARIA_UNREAD_FLAG_RE.test(label)) {
          count = Math.max(count, 1);
        }
      }
      var nodes = el.querySelectorAll('span, div');
      var lim = Math.min(nodes.length, 24);
      for (var i = 0; i < lim; i++) {
        var n = nodes[i];
        var r = n.getBoundingClientRect();
        if (r.width <= 0 || r.height <= 0 || r.width > 42 || r.height > 32) continue;
        var txt = (n.textContent || '').trim();
        if (/^\d{1,3}\+?$/.test(txt)) {
          var v = parseInt(txt, 10) || 0;
          if (v > count) count = v;
        } else if (txt === '' && r.width >= 4 && r.width <= 14 && r.height >= 4 && r.height <= 14 && isRedDotStyle(n)) {
          count = Math.max(count, 1);
        }
      }
    } catch (_) {}
    return Math.min(999, count);
  }

  function detectSiteDomUnread() {
    var isIg = matchesHost('instagram.com');
    var isThreads = matchesHost('threads.com') || matchesHost('threads.net');
    var isBsky = matchesHost('bsky.app');
    var isX = matchesHost('x.com') || matchesHost('twitter.com');
    if (!isIg && !isThreads && !isBsky && !isX) return { known: false, count: 0 };

    try {
      var candidates = [];
      var seen = new Set();
      function addEl(el) {
        if (!el || seen.has(el)) return;
        var rect = el.getBoundingClientRect();
        if (rect.width <= 0 || rect.height <= 0) return;
        seen.add(el);
        candidates.push(el);
      }

      var navSelectors = isIg
        ? 'a[href*="/direct/inbox"], a[href*="/notifications"], nav a[aria-label*="通知"], nav a[aria-label*="Notification"], nav [role="button"][aria-label*="通知"], nav [role="button"][aria-label*="Notification"], [role="navigation"] a[href*="/direct/"], [role="navigation"] [aria-label*="通知"], [role="navigation"] [aria-label*="Notification"]'
        : isThreads
        ? 'a[href*="/activity"], nav a[href*="/activity"], [role="navigation"] a[href*="/activity"]'
        : isBsky
        ? 'a[href*="/notifications"], a[href*="/messages"], nav a[href*="/notifications"], nav a[href*="/messages"]'
        : 'a[href*="/notifications"], a[href*="/messages"], nav a[href*="/notifications"], nav a[href*="/messages"]';

      var found = document.querySelectorAll(navSelectors);
      for (var i = 0; i < found.length; i++) addEl(found[i]);
      if (candidates.length === 0) return { known: false, count: 0 };

      var total = 0;
      for (var j = 0; j < candidates.length; j++) {
        total += inspectNavItemUnread(candidates[j]);
      }
      return { known: true, count: Math.min(999, total) };
    } catch (_) {
      return { known: false, count: 0 };
    }
  }

  function isNotifOrDmTarget(target) {
    try {
      var el = target && target.nodeType === 1 ? target : (target && target.parentElement);
      if (!el) return false;
      var hit = el.closest('a, button, [role="button"], [role="link"], [role="tab"]');
      if (!hit) return false;
      var href = hit.getAttribute('href') || '';
      if (href && NOTIF_HREF_RE.test(href)) return true;
      var label = ((hit.getAttribute('aria-label') || '') + ' ' + (hit.getAttribute('title') || '')).trim();
      if (label && NOTIF_LABEL_RE.test(label)) return true;
      var txt = (hit.textContent || '').trim();
      if (txt && txt.length <= 40 && NOTIF_LABEL_RE.test(txt)) return true;
    } catch (_) {}
    return false;
  }

  var lastVisibleAt = document.hidden ? 0 : Date.now();
  var lastInteractionAt = 0;
  var lastNotifActionAt = 0;
  var notifActionRawUnread = 0;
  var lastRawUnread = parseTitleUnread(document.title || '');
  var lastIncreaseAt = lastRawUnread > 0 ? Date.now() : 0;
  var suppressTitleMutation = false;
  var lastSentKey = '';
  var pendingTimers = [];

  function postTitleSync(title, unreadOverride, cleared, rawUnread) {
    var key = title + '|' + String(unreadOverride) + '|' + (cleared ? '1' : '0') + '|' + String(rawUnread);
    if (key === lastSentKey) return;
    lastSentKey = key;
    try {
      var poster = __omniPostMessage || (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function' ? window.chrome.webview.postMessage.bind(window.chrome.webview) : null);
      if (poster) {
        poster(JSON.stringify({
          token: __OMNI_TOKEN__,
          type: 'omnisns:title-sync',
          title: title,
          unreadOverride: unreadOverride,
          cleared: !!cleared,
          rawUnread: rawUnread
        }));
      }
    } catch (_) {}
  }

  function runSync(force) {
    if (suppressTitleMutation) return;
    var now = Date.now();
    var visible = !document.hidden && document.visibilityState !== 'hidden';
    var rawTitle = typeof document.title === 'string' ? document.title : '';
    var rawUnread = parseTitleUnread(rawTitle);
    if (rawUnread > lastRawUnread) {
      lastIncreaseAt = now;
    }
    lastRawUnread = rawUnread;

    var reportTitle = rawTitle;
    var unreadOverride = null;
    var cleared = false;

    if (visible && rawUnread > 0) {
      var dom = detectSiteDomUnread();
      var path = '';
      try { path = location.pathname || ''; } catch (_) {}
      var inOpenedNotif = OPENED_NOTIF_PATH_RE.test(path);
      var recentNotif = lastNotifActionAt > 0 && (now - lastNotifActionAt) >= 700 && (now - lastNotifActionAt) < 15000;
      var recentInteract = lastInteractionAt > 0 && (now - lastInteractionAt) >= 700 && (now - lastInteractionAt) < 15000;
      var settledInc = (now - lastIncreaseAt) >= 1000;
      var visibleSettled = lastVisibleAt > 0 && (now - lastVisibleAt) >= 1400;

      if (dom.known && dom.count < rawUnread && settledInc && (visibleSettled || recentInteract || recentNotif || inOpenedNotif)) {
        if (dom.count === 0) {
          cleared = true;
          unreadOverride = 0;
          var clean = stripLeadingUnread(rawTitle);
          if (clean && clean !== rawTitle) {
            suppressTitleMutation = true;
            try { document.title = clean; } catch (_) {}
            suppressTitleMutation = false;
            reportTitle = clean;
          }
        } else {
          unreadOverride = dom.count;
        }
      } else if (!dom.known && settledInc && ((recentNotif && rawUnread <= Math.max(1, notifActionRawUnread)) || (inOpenedNotif && (visibleSettled || recentInteract)))) {
        cleared = true;
        unreadOverride = 0;
        var cleanFallback = stripLeadingUnread(rawTitle);
        if (cleanFallback && cleanFallback !== rawTitle) {
          suppressTitleMutation = true;
          try { document.title = cleanFallback; } catch (_) {}
          suppressTitleMutation = false;
          reportTitle = cleanFallback;
        }
      }
    }

    if (force) lastSentKey = '';
    postTitleSync(reportTitle, unreadOverride, cleared, rawUnread);
  }

  function scheduleChecks(delays) {
    for (var c = 0; c < pendingTimers.length; c++) {
      clearTimeout(pendingTimers[c]);
    }
    pendingTimers.length = 0;
    for (var i = 0; i < delays.length; i++) {
      (function(ms) {
        var t = setTimeout(function() { runSync(false); }, ms);
        pendingTimers.push(t);
      })(delays[i]);
    }
  }

  function onRouteChange() {
    var path = '';
    try { path = location.pathname || ''; } catch (_) {}
    if (OPENED_NOTIF_PATH_RE.test(path)) {
      lastNotifActionAt = Date.now();
      notifActionRawUnread = parseTitleUnread(document.title || '');
    }
    scheduleChecks([250, 1200, 2400]);
  }

  try {
    var origPush = history.pushState;
    if (typeof origPush === 'function') {
      history.pushState = function() {
        var res = origPush.apply(this, arguments);
        onRouteChange();
        return res;
      };
    }
    var origReplace = history.replaceState;
    if (typeof origReplace === 'function') {
      history.replaceState = function() {
        var res = origReplace.apply(this, arguments);
        onRouteChange();
        return res;
      };
    }
  } catch (_) {}

  window.addEventListener('popstate', onRouteChange, { passive: true });
  window.addEventListener('hashchange', onRouteChange, { passive: true });

  document.addEventListener('click', function(e) {
    if (!e || e.isTrusted === false) return;
    var now = Date.now();
    lastInteractionAt = now;
    if (isNotifOrDmTarget(e.target)) {
      lastNotifActionAt = now;
      notifActionRawUnread = parseTitleUnread(document.title || '');
    }
    scheduleChecks([400, 1300, 2600]);
  }, true);

  document.addEventListener('visibilitychange', function() {
    if (!document.hidden && document.visibilityState !== 'hidden') {
      lastVisibleAt = Date.now();
      scheduleChecks([150, 1500, 2800]);
    }
  }, { passive: true });

  window.addEventListener('focus', function() {
    lastVisibleAt = Date.now();
    scheduleChecks([150, 1500]);
  }, { passive: true });

  function attachTitleObserver() {
    try {
      var head = document.head || document.documentElement;
      if (!head || typeof MutationObserver === 'undefined') return;
      var mo = new MutationObserver(function(muts) {
        if (suppressTitleMutation) return;
        for (var i = 0; i < muts.length; i++) {
          var t = muts[i].target;
          if ((t && t.nodeName === 'TITLE') || (t && t.parentNode && t.parentNode.nodeName === 'TITLE')) {
            runSync(false);
            return;
          }
          if (muts[i].addedNodes && muts[i].addedNodes.length) {
            for (var j = 0; j < muts[i].addedNodes.length; j++) {
              if (muts[i].addedNodes[j] && muts[i].addedNodes[j].nodeName === 'TITLE') {
                runSync(false);
                return;
              }
            }
          }
        }
      });
      mo.observe(head, { childList: true, subtree: true, characterData: true });
    } catch (_) {}
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', function() {
      attachTitleObserver();
      runSync(true);
    }, { once: true });
  } else {
    attachTitleObserver();
    runSync(true);
  }

  setInterval(function() {
    if (!document.hidden && document.visibilityState !== 'hidden') {
      runSync(false);
    }
  }, 2000);

  window.__omniCheckUnreadSync = function(force) { runSync(!!force); };
})();"#;

/// Threads / Instagram / Bluesky / mixi2 等のフォロー・アンフォロー操作を自動検知してホストへ通知するスクリプト。
pub const FOLLOW_TRACKER_JS: &str = r#"(function() {
  if (window !== window.top) return;
  if (window.__omniFollowTrackerInstalled) return;
  window.__omniFollowTrackerInstalled = true;

  var __OMNI_TOKEN__ = "__OMNI_BRIDGE_TOKEN__";
  var __omniPostMessage = (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function')
    ? window.chrome.webview.postMessage.bind(window.chrome.webview)
    : null;

  var NEGATIVE_FOLLOW_RE = /(フォロー中|フォロー済|フォロー解除|フォローをやめる|フォローを外す|フォロワー|リクエスト済|リクエスト中|承認待ち|解除|following|unfollow|followers|requested|pending|remove|cancel|block|mute)/i;
  var EXACT_FOLLOW_TEXT_RE = /^(?:[+＋]\s*)?(?:フォロー|フォローする|フォローバック|フォローバックする|フォローを返す|follow|follow\s+back)$/i;
  var ARIA_FOLLOW_RE = /^(?:(?:[+＋]\s*)?(?:フォロー|フォローする|フォローバック|follow|follow\s+back)|.+?(?:をフォロー|をフォローする|をフォローバック)|follow\s+@?[\w.\-\u3040-\u30ff\u4e00-\u9faf]+.*)$/i;
  var POST_FOLLOW_STATE_RE = /(フォロー中|フォロー済|フォロー解除|リクエスト済|リクエスト中|承認待ち|following|unfollow|requested|pending|チェック|check)/i;

  var EXACT_UNFOLLOW_TEXT_RE = /^(?:フォロー中|フォロー済|フォロー済み|フォロー解除|フォローを解除|フォローをやめる|フォローを外す|リクエスト済|リクエスト済み|リクエスト中|承認待ち|following|unfollow|requested)$/i;
  var CONFIRM_UNFOLLOW_TEXT_RE = /^(?:フォロー解除|フォローを解除|フォローをやめる|フォローを外す|unfollow)$/i;
  var ARIA_UNFOLLOW_RE = /^(?:(?:フォロー中|フォロー解除|フォローをやめる|following|unfollow)|.+?(?:のフォローを解除|のフォローをやめる|をアンフォロー)|unfollow\s+@?[\w.\-\u3040-\u30ff\u4e00-\u9faf]+.*)$/i;
  var NON_UNFOLLOW_RE = /(フォロワー|followers|ブロック|block|ミュート|mute|報告|report|削除|remove\s+follower)/i;
  var FOLLOWING_STATE_BTN_RE = /^(?:フォロー中|フォロー済|フォロー済み|相互フォロー|友達|リクエスト済|リクエスト済み|リクエスト中|承認待ち|following|friends|mutual|requested)$/i;
  var EXACT_BLOCK_CONFIRM_RE = /^(?:ブロック|ブロックする|ブロックを実行|block|block\s+user|block\s+account)$/i;
  var NON_BLOCK_RE = /(ブロック解除|ブロックを解除|ブロックリスト|ブロック中|unblock|blocked\s+accounts|blocked\s+users)/i;

  function makeChannelState() {
    return {
      lastNetworkStartAt: 0,
      lastNetworkAt: 0,
      lastDomEmitAt: 0,
      lastDomTargetKey: '',
      lastAnyEmitAt: 0,
      inFlight: 0,
      inFlightTargets: Object.create(null),
      interactionNetworkStarted: Object.create(null),
      recentTargetKeys: Object.create(null),
      emittedInteractions: Object.create(null)
    };
  }
  var states = {
    follow: makeChannelState(),
    unfollow: makeChannelState(),
    block: makeChannelState()
  };

  var userInteractionSeq = 0;
  var lastUserInteractionAt = 0;
  var lastPointerDownAt = 0;
  var lastClickedTargetHandle = '';
  var lastClickedTargetAt = 0;
  var lastBlockFollowContext = { handle: '', isFollowing: null, ts: 0 };
  var pendingAsyncAtproto = 0;
  var lastAsyncAtprotoAt = 0;

  function bumpUserInteraction(fromPointerDown) {
    var now = Date.now();
    if (fromPointerDown) {
      userInteractionSeq++;
      lastPointerDownAt = now;
      lastUserInteractionAt = now;
    } else if (now - lastPointerDownAt > 500) {
      userInteractionSeq++;
      lastUserInteractionAt = now;
    } else {
      lastUserInteractionAt = now;
    }
  }

  document.addEventListener('pointerdown', function(e) {
    if (e && (e.isTrusted === false || (typeof e.button === 'number' && e.button !== 0))) return;
    bumpUserInteraction(true);
  }, true);

  document.addEventListener('keydown', function(e) {
    if (e && e.isTrusted !== false && (e.key === 'Enter' || e.key === ' ')) {
      bumpUserInteraction(true);
    }
  }, true);

  function currentInteractionId() {
    var now = Date.now();
    if (userInteractionSeq > 0 && now - lastUserInteractionAt <= 3000) {
      return userInteractionSeq;
    }
    return 0;
  }

  function detectCurrentService() {
    try {
      var h = (window.location && window.location.hostname ? window.location.hostname : '').toLowerCase();
      if (h === 'instagram.com' || h.slice(-14) === '.instagram.com') return 'instagram';
      if (h === 'threads.net' || h.slice(-12) === '.threads.net' || h === 'threads.com' || h.slice(-12) === '.threads.com') return 'threads';
      if (h === 'bsky.app' || h.slice(-9) === '.bsky.app') return 'bluesky';
      if (h === 'mixi.social' || h.slice(-12) === '.mixi.social') return 'mixi2';
      if (h === 'x.com' || h.slice(-6) === '.x.com' || h === 'twitter.com' || h.slice(-12) === '.twitter.com') return 'x';
      if (h === 'tiktok.com' || h.slice(-11) === '.tiktok.com') return 'tiktok';
      if (h === 'facebook.com' || h.slice(-13) === '.facebook.com') return 'facebook';
    } catch (_) {}
    return '';
  }

  function canonicalizeTargetKey(rawKey, fallbackHandle) {
    try {
      if (typeof window.__omniCanonicalTargetKey === 'function') {
        var c = window.__omniCanonicalTargetKey(rawKey || '', fallbackHandle || '');
        if (c) return String(c).trim().toLowerCase();
      }
    } catch (_) {}
    var k = String(rawKey || '').trim().toLowerCase();
    if (k) return k;
    return String(fallbackHandle || '').trim().toLowerCase();
  }

  function pruneOldMap(map, now, maxAgeMs) {
    for (var k in map) {
      var v = map[k];
      var ts = typeof v === 'number' ? v : (v && v.ts ? v.ts : 0);
      if (now - ts > maxAgeMs) delete map[k];
    }
  }

  function markInteractionEmitted(st, interactionId, cKey, source, now) {
    if (!interactionId || interactionId <= 0) return;
    var rec = st.emittedInteractions[interactionId];
    if (!rec || typeof rec !== 'object') {
      rec = { ts: now, keys: Object.create(null), anyUntargeted: false, source: source };
      st.emittedInteractions[interactionId] = rec;
    } else {
      rec.ts = now;
    }
    if (cKey) rec.keys[cKey] = true;
    else rec.anyUntargeted = true;
  }

  function emitRelation(action, source, targetKey, interactionId) {
    var st = states[action];
    if (!st) return;
    var now = Date.now();
    var cKey = canonicalizeTargetKey(targetKey, '');
    pruneOldMap(st.emittedInteractions, now, 15000);
    pruneOldMap(st.recentTargetKeys, now, 15000);
    pruneOldMap(st.interactionNetworkStarted, now, 15000);

    if (cKey && st.recentTargetKeys[cKey] && now - st.recentTargetKeys[cKey] < 4500) {
      if (source === 'network') st.lastNetworkAt = now;
      return;
    }

    if (interactionId && interactionId > 0) {
      var irec = st.emittedInteractions[interactionId];
      if (irec) {
        if (source === 'network') {
          var alreadySameKey = !!(cKey && irec.keys && irec.keys[cKey]);
          var alreadyUntargetedOrDom = !cKey || irec.anyUntargeted || (irec.source === 'dom' && (!cKey || !st.lastDomTargetKey || st.lastDomTargetKey === cKey));
          if (alreadySameKey || alreadyUntargetedOrDom) {
            st.lastNetworkAt = now;
            if (cKey) st.recentTargetKeys[cKey] = now;
            return;
          }
        } else {
          return;
        }
      }
    }

    if (source === 'network') {
      if (now - st.lastDomEmitAt < 2500 && (!cKey || !st.lastDomTargetKey || st.lastDomTargetKey === cKey)) {
        st.lastNetworkAt = now;
        if (cKey) st.recentTargetKeys[cKey] = now;
        markInteractionEmitted(st, interactionId, cKey, source, now);
        return;
      }
      if (!cKey && now - st.lastAnyEmitAt < 1200) {
        st.lastNetworkAt = now;
        return;
      }
      st.lastNetworkAt = now;
      st.lastAnyEmitAt = now;
      if (cKey) st.recentTargetKeys[cKey] = now;
      markInteractionEmitted(st, interactionId, cKey, source, now);
    } else {
      if (!cKey && now - st.lastAnyEmitAt < 2500) return;
      st.lastDomEmitAt = now;
      st.lastDomTargetKey = cKey;
      st.lastAnyEmitAt = now;
      if (cKey) st.recentTargetKeys[cKey] = now;
      markInteractionEmitted(st, interactionId, cKey, source, now);
    }

    // 同一ユーザーへのフォロー⇔解除の連続トグルを正確に計測するため、逆アクションの重複抑制を解除する
    if (cKey) {
      var opp = action === 'follow' ? states.unfollow : (action === 'unfollow' ? states.follow : null);
      if (opp) delete opp.recentTargetKeys[cKey];
    }

    try {
      if (typeof window.__omniOnFollowAction === 'function') {
        var fallbackHandle = (lastClickedTargetHandle && now - lastClickedTargetAt <= 5000)
          ? lastClickedTargetHandle
          : '';
        window.__omniOnFollowAction(action, cKey || targetKey || '', fallbackHandle);
      }
    } catch (_) {}
    try {
      var poster = __omniPostMessage || (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function' ? window.chrome.webview.postMessage.bind(window.chrome.webview) : null);
      if (poster) {
        poster(JSON.stringify({
          token: __OMNI_TOKEN__,
          type: action === 'unfollow' ? 'omnisns:unfollow' : 'omnisns:follow',
          source: source || 'auto',
          service: detectCurrentService()
        }));
      }
    } catch (_) {}
  }

  function extractFetchUrl(input) {
    try {
      if (typeof input === 'string') return input;
      if (!input) return '';
      if (typeof URL !== 'undefined' && input instanceof URL) return input.href || String(input);
      if (typeof input === 'object') {
        if (typeof input.url === 'string' && input.url) return input.url;
        if (typeof input.href === 'string' && input.href) return input.href;
        if (typeof input.toString === 'function') {
          var s = String(input);
          if (s && s !== '[object Object]' && s !== '[object Request]') return s;
        }
      }
    } catch (_) {}
    return '';
  }

  function decodeBytesToString(bytes) {
    try {
      var slice = bytes.length > 16384 ? bytes.subarray(0, 16384) : bytes;
      if (typeof TextDecoder === 'function') {
        return new TextDecoder('utf-8').decode(slice);
      }
      var out = '';
      for (var i = 0; i < slice.length; i++) out += String.fromCharCode(slice[i]);
      return out;
    } catch (_) {}
    return '';
  }

  function bodyToSearchString(body) {
    if (!body) return '';
    try {
      if (typeof body === 'string') return body.slice(0, 16384);
      if (typeof URLSearchParams !== 'undefined' && body instanceof URLSearchParams) {
        return body.toString().slice(0, 16384);
      }
      if (typeof ArrayBuffer !== 'undefined') {
        if (body instanceof ArrayBuffer) {
          return decodeBytesToString(new Uint8Array(body));
        }
        if (typeof ArrayBuffer.isView === 'function' && ArrayBuffer.isView(body)) {
          return decodeBytesToString(new Uint8Array(body.buffer, body.byteOffset, body.byteLength));
        }
      }
      if (typeof FormData !== 'undefined' && body instanceof FormData) {
        var parts = [];
        body.forEach(function(v, k) {
          if (typeof v === 'string') parts.push(k + '=' + v.slice(0, 256));
        });
        return parts.join('&').slice(0, 16384);
      }
    } catch (_) {}
    return '';
  }

  function isCandidateAsyncBodyUrl(rawUrl) {
    var u = String(rawUrl || '').toLowerCase();
    return u.indexOf('com.atproto.repo.') >= 0 ||
           u.indexOf('/graphql') >= 0 ||
           u.indexOf('/friendships/') >= 0 ||
           u.indexOf('/api/v1/accounts/') >= 0 ||
           u.indexOf('/api/following/') >= 0 ||
           u.indexOf('/api/blocking/') >= 0 ||
           u.indexOf('/api/commit/follow') >= 0 ||
           u.indexOf('/blocks/create') >= 0;
  }

  function extractTargetKey(url, decodedBody) {
    try {
      var m = /\/friendships\/(?:create|destroy|block)\/([^\/?#]+)/i.exec(url) ||
              /\/web\/friendships\/([^\/?#]+)\/(?:follow|unfollow|block)/i.exec(url) ||
              /\/api\/v1\/accounts\/([^\/?#]+)\/(?:follow|unfollow|block)/i.exec(url);
      if (m && m[1]) return String(m[1]).trim().toLowerCase();

      m = /"(?:target_user_id|targetUserId|blocked_user_id|blockedUserId|to_user_id|toUserId|target_id|subscribee_id|subject|rkey)"\s*:\s*"?([a-z0-9:._-]+)"?/i.exec(decodedBody) ||
          /(?:^|&)(?:target_user_id|blocked_user_id|to_user_id|target_id)=([a-z0-9._-]+)/i.exec(decodedBody);
      if (m && m[1]) return String(m[1]).trim().toLowerCase();

      m = /"(?:user_id|profile_id|userId)"\s*:\s*"?([a-z0-9:._-]+)"?/i.exec(decodedBody) ||
          /(?:^|&)user_id=([a-z0-9._-]+)/i.exec(decodedBody) ||
          /[?&]user_id=([a-z0-9._-]+)/i.exec(url);
      if (m && m[1]) return String(m[1]).trim().toLowerCase();
    } catch (_) {}
    return '';
  }

  function detectDomFollowingInScope(scope, excludeDialog) {
    try {
      if (!scope || !scope.querySelectorAll) return null;
      var btns = scope.querySelectorAll('button, [role="button"]');
      var sawUnfollowed = false;
      for (var i = 0; i < btns.length && i < 60; i++) {
        var b = btns[i];
        if (b.closest && b.closest('nav, [role="navigation"]')) continue;
        if (excludeDialog && b.closest && b.closest('[role="dialog"], [role="alertdialog"]')) continue;
        if (isElementHidden(b)) continue;
        var lbl = readElementLabels(b);
        var txt = lbl.text || '';
        if (txt && txt.length <= 24) {
          if (FOLLOWING_STATE_BTN_RE.test(txt)) return true;
          if (EXACT_FOLLOW_TEXT_RE.test(txt)) sawUnfollowed = true;
        }
      }
      if (sawUnfollowed) return false;
    } catch (_) {}
    return null;
  }

  function detectProfileDomFollowingState() {
    try {
      var header = document.querySelector('main header, [role="main"] header, header');
      var res = header ? detectDomFollowingInScope(header, true) : null;
      if (res !== null) return res;
      var main = document.querySelector('main, [role="main"]');
      if (main) return detectDomFollowingInScope(main, true);
    } catch (_) {}
    return null;
  }

  function isTargetFollowedForBlock(targetKey, fallbackHandle) {
    try {
      var now = Date.now();
      var fb = fallbackHandle || ((lastClickedTargetHandle && now - lastClickedTargetAt <= 15000) ? lastClickedTargetHandle : '');
      var curProfile = (typeof window.__omniResolveProfileHandle === 'function')
        ? String(window.__omniResolveProfileHandle() || '').trim().toLowerCase()
        : '';
      var key = String(targetKey || '').trim().toLowerCase();
      var targetH = fb ? String(fb).trim().toLowerCase() : (!/^\d+$/.test(key) ? key : '');

      if (curProfile && (!targetH || targetH === curProfile)) {
        var liveDom = detectProfileDomFollowingState();
        if (liveDom !== null) return liveDom;
      }
      if (typeof window.__omniIsFollowingUser === 'function') {
        var cached = window.__omniIsFollowingUser(key, fb);
        if (typeof cached === 'boolean') return cached;
      }
      if (lastBlockFollowContext.isFollowing !== null &&
          now - lastBlockFollowContext.ts <= 30000 &&
          (!targetH || !lastBlockFollowContext.handle || lastBlockFollowContext.handle === targetH)) {
        return lastBlockFollowContext.isFollowing;
      }
      if (!curProfile) {
        var fallbackDom = detectProfileDomFollowingState();
        if (fallbackDom === true) return true;
      }
    } catch (_) {}
    return false;
  }

  function handleBlockCompleted(source, targetKey, interactionId, wasFollowing, fallbackHandle) {
    var bst = states.block;
    var now = Date.now();
    if (source === 'network') {
      bst.lastNetworkAt = now;
    } else {
      bst.lastDomEmitAt = now;
    }
    bst.lastAnyEmitAt = now;
    if (wasFollowing) {
      emitRelation('unfollow', source, targetKey, interactionId);
    } else {
      try {
        if (typeof window.__omniOnFollowAction === 'function') {
          window.__omniOnFollowAction('unfollow', targetKey || '', fallbackHandle || '');
        }
      } catch (_) {}
    }
  }

  function detectRelationApiRequest(rawUrl, method, rawBody) {
    try {
      var m = (method || 'GET').toUpperCase();
      if (m !== 'POST') return null;
      var url = String(rawUrl || '');
      var lowerUrl = url.toLowerCase();
      var body = bodyToSearchString(rawBody);
      var decodedBody = body;
      try {
        if (body.indexOf('%') >= 0) decodedBody = decodeURIComponent(body.replace(/\+/g, ' '));
      } catch (_) {}
      var lowerBody = decodedBody.toLowerCase();

      if ((/\/friendships\/block(?:\/|\?|$)/i.test(lowerUrl) ||
           /\/web\/friendships\/[^\/?#]+\/block(?:\/|\?|$)/i.test(lowerUrl)) &&
          !/unblock/i.test(lowerUrl)) {
        return { action: 'block', targetKey: extractTargetKey(url, decodedBody) };
      }

      if (/\/friendships\/destroy(?:\/|\?|$)/i.test(lowerUrl) ||
          /\/web\/friendships\/[^\/?#]+\/unfollow(?:\/|\?|$)/i.test(lowerUrl)) {
        return { action: 'unfollow', targetKey: extractTargetKey(url, decodedBody) };
      }

      if (/\/friendships\/create(?:\/|\?|$)/i.test(lowerUrl) ||
          /\/web\/friendships\/[^\/?#]+\/follow(?:\/|\?|$)/i.test(lowerUrl)) {
        if (!/unfollow|destroy/i.test(lowerUrl)) {
          return { action: 'follow', targetKey: extractTargetKey(url, decodedBody) };
        }
        return null;
      }

      if (/\/(?:api\/)?graphql(?:\/|\?|$)/i.test(lowerUrl)) {
        var fnameMatch = /(?:fb_api_req_friendly_name|friendlyname)["'=\s:]+([a-z0-9_]+)/i.exec(decodedBody);
        var fname = fnameMatch ? fnameMatch[1] : '';
        if (fname) {
          if (/block/i.test(fname) &&
              !/unblock|remove.?block|delete.?block|destroy|list|count|query|fetch|load|get|status|info|show|check|modal|dialog|sheet|suggest|setting|privacy|history|blocked.?account|blocked.?user|blocked.?list/i.test(fname) &&
              /(?:mutation|create|add|blockuser|blockaccount|userblock|block_user|block_account)/i.test(fname)) {
            return { action: 'block', targetKey: extractTargetKey(url, decodedBody) };
          }
          if (/remove.?follower|block|mute|restrict|suggestion|recommend|list|count|query|fetch|load|get|status|info|chaining|similar|show|check|batch|many|bulk|sync|refresh|feed|timeline|modal|dialog|sheet/i.test(fname)) {
            return null;
          }
          if (/unfollow/i.test(fname) ||
              (/(?:friendship|follow)/i.test(fname) && /(?:destroy|delete|cancel)/i.test(fname))) {
            return { action: 'unfollow', targetKey: extractTargetKey(url, decodedBody) };
          }
          if (/follow/i.test(fname) && /(?:mutation|create|add)/i.test(fname) &&
              !/unfollow|destroy|remove|cancel|follower|following/i.test(fname)) {
            return { action: 'follow', targetKey: extractTargetKey(url, decodedBody) };
          }
          return null;
        }
        if (/usebarcelonablockmutation|barcelonablockmutation|polarisblockusermutation|usepolarisblockmutation|polarisblockmutation|textpostappblockmutation|igwebprofileblockmutation|cometblockusermutation|usecometblockmutation|friendingcometblockmutation|polarisfriendshipsblock/i.test(lowerBody) &&
            !/unblock/i.test(lowerBody)) {
          return { action: 'block', targetKey: extractTargetKey(url, decodedBody) };
        }
        if (/usebarcelonaunfollowmutation|barcelonaunfollowmutation|polarisfriendshipsunfollow|polarisunfollowmutation|usepolarisunfollowmutation|polarisuserunfollowmutation|igwebprofileunfollowmutation|textpostappunfollowmutation|friendingcometunfollowmutation|polarisfriendshipsdestroy/i.test(lowerBody)) {
          return { action: 'unfollow', targetKey: extractTargetKey(url, decodedBody) };
        }
        if (/usebarcelonafollowmutation|barcelonafollowmutation|polarisfriendshipsfollow|polarisfollowmutation|usepolarisfollowmutation|polarisuserfollowmutation|igwebprofilefollowmutation|textpostappfollowmutation|friendingcometfollowmutation/i.test(lowerBody) &&
            !/unfollow|destroy/i.test(lowerBody)) {
          return { action: 'follow', targetKey: extractTargetKey(url, decodedBody) };
        }
        return null;
      }

      if (lowerUrl.indexOf('com.atproto.repo.createrecord') >= 0) {
        var trimmedCreate = decodedBody.trim();
        if (trimmedCreate && trimmedCreate[0] === '{') {
          try {
            var cObj = JSON.parse(trimmedCreate);
            var cCol = cObj && typeof cObj.collection === 'string' ? cObj.collection.toLowerCase() : '';
            var cSubj = (cObj && cObj.record && typeof cObj.record.subject === 'string') ? cObj.record.subject.trim().toLowerCase() : '';
            if (cCol === 'app.bsky.graph.follow') {
              return { action: 'follow', targetKey: cSubj || extractTargetKey(url, decodedBody), atprotoCreate: true };
            }
            if (cCol === 'app.bsky.graph.block') {
              return { action: 'block', targetKey: cSubj || extractTargetKey(url, decodedBody), atprotoCreate: true };
            }
            return null;
          } catch (_) {}
        }
        if (lowerBody.indexOf('app.bsky.graph.follow') >= 0) {
          return { action: 'follow', targetKey: extractTargetKey(url, decodedBody), atprotoCreate: true };
        }
        if (lowerBody.indexOf('app.bsky.graph.block') >= 0) {
          return { action: 'block', targetKey: extractTargetKey(url, decodedBody), atprotoCreate: true };
        }
        return null;
      }
      if (lowerUrl.indexOf('com.atproto.repo.deleterecord') >= 0) {
        var trimmedDel = decodedBody.trim();
        if (trimmedDel && trimmedDel[0] === '{') {
          try {
            var dObj = JSON.parse(trimmedDel);
            var dCol = dObj && typeof dObj.collection === 'string' ? dObj.collection.toLowerCase() : '';
            var dRkey = dObj && typeof dObj.rkey === 'string' ? dObj.rkey.trim().toLowerCase() : '';
            if (dCol === 'app.bsky.graph.follow') {
              return { action: 'unfollow', targetKey: dRkey || extractTargetKey(url, decodedBody) };
            }
            return null;
          } catch (_) {}
        }
        if (lowerBody.indexOf('app.bsky.graph.follow') >= 0) {
          return { action: 'unfollow', targetKey: extractTargetKey(url, decodedBody) };
        }
        return null;
      }
      if (lowerUrl.indexOf('com.atproto.repo.applywrites') >= 0) {
        var trimmedAw = decodedBody.trim();
        if (trimmedAw && trimmedAw[0] === '{') {
          try {
            var awObj = JSON.parse(trimmedAw);
            if (awObj && Array.isArray(awObj.writes)) {
              var awActions = [];
              for (var wi = 0; wi < awObj.writes.length; wi++) {
                var w = awObj.writes[wi];
                if (!w || typeof w !== 'object') continue;
                var wType = String(w['\x24type'] || '').toLowerCase();
                var wCol = String(w.collection || '').toLowerCase();
                var wSubj = (w.value && typeof w.value.subject === 'string') ? w.value.subject.trim().toLowerCase() : '';
                var wRkey = typeof w.rkey === 'string' ? w.rkey.trim().toLowerCase() : '';
                if (wCol === 'app.bsky.graph.follow' && wType.indexOf('#create') >= 0) {
                  awActions.push({ action: 'follow', targetKey: wSubj || wRkey });
                } else if (wCol === 'app.bsky.graph.follow' && wType.indexOf('#delete') >= 0) {
                  awActions.push({ action: 'unfollow', targetKey: wRkey });
                } else if (wCol === 'app.bsky.graph.block' && wType.indexOf('#create') >= 0) {
                  awActions.push({ action: 'block', targetKey: wSubj || wRkey });
                }
              }
              if (awActions.length === 1) return awActions[0];
              if (awActions.length > 1) return { action: awActions[0].action, targetKey: awActions[0].targetKey, batch: awActions };
            }
            return null;
          } catch (_) {}
        }
        return null;
      }

      if (/\/api\/v1\/accounts\/[^\/?#]+\/block(?:\?|$)/i.test(lowerUrl)) {
        return { action: 'block', targetKey: extractTargetKey(url, decodedBody) };
      }
      if (/\/api\/v1\/accounts\/[^\/?#]+\/unfollow(?:\?|$)/i.test(lowerUrl)) {
        return { action: 'unfollow', targetKey: extractTargetKey(url, decodedBody) };
      }
      if (/\/api\/v1\/accounts\/[^\/?#]+\/follow(?:\?|$)/i.test(lowerUrl)) {
        return { action: 'follow', targetKey: extractTargetKey(url, decodedBody) };
      }
      if (/\/api\/blocking\/create(?:\?|$)/i.test(lowerUrl)) {
        return { action: 'block', targetKey: extractTargetKey(url, decodedBody) };
      }
      if (/\/api\/following\/delete(?:\?|$)/i.test(lowerUrl)) {
        return { action: 'unfollow', targetKey: extractTargetKey(url, decodedBody) };
      }
      if (/\/api\/following\/create(?:\?|$)/i.test(lowerUrl)) {
        return { action: 'follow', targetKey: extractTargetKey(url, decodedBody) };
      }
      if (/\/(?:api|aweme\/v\d+)\/commit\/block/i.test(lowerUrl) &&
          !/unblock|block_type=0/i.test(lowerUrl) &&
          !/"block_type"\s*:\s*0/i.test(lowerBody)) {
        return { action: 'block', targetKey: extractTargetKey(url, decodedBody) };
      }
      if (/\/blocks\/create\.json(?:\?|$)/i.test(lowerUrl)) {
        return { action: 'block', targetKey: extractTargetKey(url, decodedBody) };
      }
      if (/\/api\/commit\/follow\/user/i.test(lowerUrl)) {
        if (/[?&]type=1(?:&|$)/i.test(lowerUrl) || /(?:^|&)type=1(?:&|$)|"type"\s*:\s*1/i.test(lowerBody)) {
          return { action: 'follow', targetKey: extractTargetKey(url, decodedBody) };
        }
        if (/[?&]type=0(?:&|$)/i.test(lowerUrl) || /(?:^|&)type=0(?:&|$)|"type"\s*:\s*0/i.test(lowerBody)) {
          return { action: 'unfollow', targetKey: extractTargetKey(url, decodedBody) };
        }
      }
    } catch (_) {}
    return null;
  }

  function beginTrackedRelationReq(relReq, reqInteractionId) {
    var items = (relReq && Array.isArray(relReq.batch) && relReq.batch.length > 0) ? relReq.batch : (relReq ? [relReq] : []);
    var now = Date.now();
    var tracked = [];
    for (var i = 0; i < items.length; i++) {
      var item = items[i];
      var st = item ? states[item.action] : null;
      if (!st) continue;
      st.lastNetworkStartAt = now;
      st.inFlight++;
      if (reqInteractionId > 0) st.interactionNetworkStarted[reqInteractionId] = now;
      var cKey = canonicalizeTargetKey(item.targetKey, '');
      if (cKey) st.inFlightTargets[cKey] = (st.inFlightTargets[cKey] || 0) + 1;
      var blockFbHandle = '';
      var blockWasFollowing = false;
      if (item.action === 'block') {
        blockFbHandle = (lastClickedTargetHandle && now - lastClickedTargetAt <= 15000) ? lastClickedTargetHandle : '';
        blockWasFollowing = isTargetFollowedForBlock(item.targetKey, blockFbHandle);
      }
      tracked.push({
        item: item,
        st: st,
        cKey: cKey,
        blockFbHandle: blockFbHandle,
        blockWasFollowing: blockWasFollowing,
        atprotoCreate: !!relReq.atprotoCreate
      });
    }
    return tracked;
  }

  function finishTrackedRelationReq(tracked, ok, reqInteractionId, resObj) {
    for (var i = 0; i < tracked.length; i++) {
      var tr = tracked[i];
      tr.st.inFlight = Math.max(0, tr.st.inFlight - 1);
      if (tr.cKey && tr.st.inFlightTargets[tr.cKey]) {
        tr.st.inFlightTargets[tr.cKey] = Math.max(0, tr.st.inFlightTargets[tr.cKey] - 1);
        if (tr.st.inFlightTargets[tr.cKey] === 0) delete tr.st.inFlightTargets[tr.cKey];
      }
      if (!ok) continue;
      if (tr.atprotoCreate && tr.item.action === 'follow' && resObj && typeof resObj.clone === 'function') {
        try {
          var clonedRes = resObj.clone();
          (function(targetKeyForBind, cr) {
            var parseP = typeof cr.json === 'function'
              ? cr.json()
              : (typeof cr.text === 'function' ? cr.text().then(function(t) { return JSON.parse(t); }) : null);
            if (parseP && typeof parseP.then === 'function') {
              parseP.then(function(d) {
                if (d && typeof d.uri === 'string' && typeof window.__omniBindBlueskyFollowUri === 'function') {
                  window.__omniBindBlueskyFollowUri(targetKeyForBind, d.uri);
                }
              }).catch(function() {});
            }
          })(tr.item.targetKey, clonedRes);
        } catch (_) {}
      }
      try {
        if (tr.item.action === 'block') {
          handleBlockCompleted('network', tr.item.targetKey, reqInteractionId, tr.blockWasFollowing, tr.blockFbHandle);
        } else {
          emitRelation(tr.item.action, 'network', tr.item.targetKey, reqInteractionId);
        }
      } catch (_) {}
    }
  }

  try {
    var origFetch = window.fetch;
    if (typeof origFetch === 'function') {
      window.fetch = function(input, init) {
        var isInternal = !!(init && init.__omniStatsInternal);
        if (isInternal) return origFetch.apply(this, arguments);
        var reqUrl = '';
        var reqMethod = 'GET';
        var reqBody = null;
        try {
          reqUrl = extractFetchUrl(input);
          if (input && typeof input === 'object' && input.method) reqMethod = input.method;
          if (init && typeof init === 'object') {
            if (init.method) reqMethod = init.method;
            if (init.body !== undefined) reqBody = init.body;
          }
        } catch (_) {}

        var reqInteractionId = currentInteractionId();
        var asyncBodyPromise = null;
        var isPost = String(reqMethod || 'GET').toUpperCase() === 'POST';
        var lowerReqUrl = String(reqUrl || '').toLowerCase();
        var isAtprotoWrite = isPost && (
          lowerReqUrl.indexOf('com.atproto.repo.createrecord') >= 0 ||
          lowerReqUrl.indexOf('com.atproto.repo.deleterecord') >= 0 ||
          lowerReqUrl.indexOf('com.atproto.repo.applywrites') >= 0
        );

        if (isPost && isCandidateAsyncBodyUrl(reqUrl)) {
          try {
            if (reqBody === null && input && typeof input === 'object' && typeof input.clone === 'function') {
              asyncBodyPromise = input.clone().text().catch(function() { return ''; });
            } else if (reqBody && typeof Blob !== 'undefined' && reqBody instanceof Blob && typeof reqBody.text === 'function') {
              asyncBodyPromise = reqBody.text().catch(function() { return ''; });
            }
          } catch (_) {}
        }

        var relReq = asyncBodyPromise ? null : detectRelationApiRequest(reqUrl, reqMethod, reqBody);
        var tracked = relReq ? beginTrackedRelationReq(relReq, reqInteractionId) : [];
        if (asyncBodyPromise && isAtprotoWrite) {
          pendingAsyncAtproto++;
          lastAsyncAtprotoAt = Date.now();
          if (reqInteractionId > 0) {
            states.follow.interactionNetworkStarted[reqInteractionId] = lastAsyncAtprotoAt;
            states.unfollow.interactionNetworkStarted[reqInteractionId] = lastAsyncAtprotoAt;
          }
        }

        var promise = origFetch.apply(this, arguments);
        if (asyncBodyPromise && promise && typeof promise.then === 'function') {
          var asyncTracked = null;
          var bodyResolved = asyncBodyPromise.then(function(bodyText) {
            var detected = detectRelationApiRequest(reqUrl, reqMethod, bodyText);
            if (detected) {
              asyncTracked = beginTrackedRelationReq(detected, reqInteractionId);
            }
            return { detected: detected, bodyText: bodyText };
          }, function() {
            return { detected: null, bodyText: '' };
          });
          promise.then(function(res) {
            bodyResolved.then(function(info) {
              if (isAtprotoWrite) pendingAsyncAtproto = Math.max(0, pendingAsyncAtproto - 1);
              if (asyncTracked && asyncTracked.length > 0) {
                finishTrackedRelationReq(asyncTracked, !!(res && res.ok), reqInteractionId, res);
              } else if (res && res.ok && isAtprotoWrite && lowerReqUrl.indexOf('com.atproto.repo.createrecord') >= 0 && !info.bodyText && typeof res.clone === 'function') {
                // リクエストボディが読めなかった場合のフォールバック: createRecord 応答の AT-URI から判定
                res.clone().text().then(function(rtxt) {
                  var lowerR = String(rtxt || '').toLowerCase();
                  if (lowerR.indexOf('/app.bsky.graph.follow/') >= 0) {
                    emitRelation('follow', 'network', '', reqInteractionId);
                  }
                }).catch(function() {});
              }
            });
          }, function() {
            bodyResolved.then(function() {
              if (isAtprotoWrite) pendingAsyncAtproto = Math.max(0, pendingAsyncAtproto - 1);
              if (asyncTracked && asyncTracked.length > 0) {
                finishTrackedRelationReq(asyncTracked, false, reqInteractionId, null);
              }
            });
          });
        } else if (tracked.length > 0 && promise && typeof promise.then === 'function') {
          promise.then(function(res) {
            finishTrackedRelationReq(tracked, !!(res && res.ok), reqInteractionId, res);
          }, function() {
            finishTrackedRelationReq(tracked, false, reqInteractionId, null);
          });
        } else if (tracked.length > 0) {
          finishTrackedRelationReq(tracked, false, reqInteractionId, null);
        }
        return promise;
      };
    }
  } catch (_) {}

  try {
    var origOpen = XMLHttpRequest.prototype.open;
    var origSend = XMLHttpRequest.prototype.send;
    if (typeof origOpen === 'function' && typeof origSend === 'function') {
      XMLHttpRequest.prototype.open = function(method, url) {
        try {
          this.__omniMethod = method;
          this.__omniUrl = typeof url === 'string' ? url : extractFetchUrl(url);
        } catch (_) {}
        return origOpen.apply(this, arguments);
      };
      XMLHttpRequest.prototype.send = function(body) {
        try {
          var relReq = detectRelationApiRequest(this.__omniUrl, this.__omniMethod, body);
          if (relReq) {
            var reqInteractionId = currentInteractionId();
            var tracked = beginTrackedRelationReq(relReq, reqInteractionId);
            if (tracked.length > 0) {
              var done = false;
              var finishXhr = function(ok) {
                if (!done) {
                  done = true;
                  finishTrackedRelationReq(tracked, ok, reqInteractionId, null);
                }
              };
              this.addEventListener('load', function() {
                finishXhr(this.status >= 200 && this.status < 300);
              }, { once: true });
              this.addEventListener('error', function() { finishXhr(false); }, { once: true });
              this.addEventListener('abort', function() { finishXhr(false); }, { once: true });
              this.addEventListener('timeout', function() { finishXhr(false); }, { once: true });
            }
          }
        } catch (_) {}
        return origSend.apply(this, arguments);
      };
    }
  } catch (_) {}

  function normalizeLabel(s) {
    return String(s || '').replace(/\s+/g, ' ').trim();
  }

  function readElementLabels(el) {
    var text = '';
    var aria = '';
    try {
      text = normalizeLabel(el.innerText || el.textContent || '');
      aria = normalizeLabel(el.getAttribute('aria-label') || '');
      if (!aria) {
        var svg = el.querySelector('svg[aria-label], [aria-label]');
        if (svg) aria = normalizeLabel(svg.getAttribute('aria-label') || '');
      }
    } catch (_) {}
    return { text: text, aria: aria };
  }

  function isFollowButtonElement(el) {
    if (!el || el.disabled) return false;
    try {
      if (el.getAttribute('aria-disabled') === 'true') return false;
      if (el.closest('nav')) return false;
      if (el.tagName && el.tagName.toUpperCase() === 'A') {
        var href = (el.getAttribute('href') || '').toLowerCase();
        if (/\/(following|followers)(?:\/|\?|$)/.test(href)) return false;
      }
      var labels = readElementLabels(el);
      if (labels.text && NEGATIVE_FOLLOW_RE.test(labels.text)) return false;
      if (labels.text && labels.text.length <= 24 && EXACT_FOLLOW_TEXT_RE.test(labels.text)) {
        return true;
      }
      if (labels.aria && NEGATIVE_FOLLOW_RE.test(labels.aria)) return false;
      if (!labels.text && labels.aria && labels.aria.length <= 64 && ARIA_FOLLOW_RE.test(labels.aria)) {
        return true;
      }
      if (labels.text && labels.text.length <= 4 && /^[+＋]$/.test(labels.text) &&
          labels.aria && labels.aria.length <= 64 && ARIA_FOLLOW_RE.test(labels.aria)) {
        return true;
      }
      var tid = (el.getAttribute('data-testid') || '').toLowerCase();
      if (tid === 'followbtn' && (!labels.text || !POST_FOLLOW_STATE_RE.test(labels.text))) {
        return true;
      }
    } catch (_) {}
    return false;
  }

  function isUnfollowButtonElement(el) {
    if (!el || el.disabled) return false;
    try {
      if (el.getAttribute('aria-disabled') === 'true') return false;
      if (el.closest('nav')) return false;
      if (el.tagName && el.tagName.toUpperCase() === 'A') {
        var href = (el.getAttribute('href') || '').toLowerCase();
        if (/\/(following|followers)(?:\/|\?|$)/.test(href)) return false;
      }
      var labels = readElementLabels(el);
      if (labels.text && NON_UNFOLLOW_RE.test(labels.text)) return false;
      if (labels.aria && NON_UNFOLLOW_RE.test(labels.aria)) return false;
      if (labels.text && labels.text.length <= 24 && EXACT_UNFOLLOW_TEXT_RE.test(labels.text)) {
        return true;
      }
      if (!labels.text && labels.aria && labels.aria.length <= 64 && ARIA_UNFOLLOW_RE.test(labels.aria)) {
        return true;
      }
    } catch (_) {}
    return false;
  }

  function isElementHidden(el) {
    try {
      if (!el.isConnected) return true;
      var style = window.getComputedStyle(el);
      if (!style || style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') {
        return true;
      }
      var rect = el.getBoundingClientRect();
      return rect.width < 1 || rect.height < 1;
    } catch (_) {
      return false;
    }
  }

  function extractHandleNearButton(btn) {
    try {
      if (!btn) return '';
      var row = btn.closest ? btn.closest('[data-omni-ff-row]') : null;
      if (row) {
        var rh = (row.getAttribute('data-omni-ff-row') || '').trim().toLowerCase();
        if (rh) return rh;
      }
      var labels = readElementLabels(btn);
      var aria = labels.aria || '';
      var am = /^@?([a-z0-9._-]{1,40})\s*(?:をフォロー|のフォロー)/i.exec(aria) ||
               /^(?:follow|unfollow)\s+@?([a-z0-9._-]{1,40})/i.exec(aria);
      if (am && am[1]) return am[1].toLowerCase();
      var cur = btn.parentElement;
      for (var d = 0; d < 6 && cur && cur !== document.body; d++) {
        if (typeof window.__omniExtractHandleFromRow === 'function') {
          var eh = window.__omniExtractHandleFromRow(cur);
          if (eh) return eh;
        }
        var imgs = cur.querySelectorAll ? cur.querySelectorAll('img[alt]') : [];
        for (var j = 0; j < imgs.length && j < 4; j++) {
          var alt = (imgs[j].getAttribute('alt') || '').trim();
          var im = /^@?([a-z0-9._-]{1,40})(?:のプロフィール写真|'s profile picture)/i.exec(alt);
          if (im && im[1]) return im[1].toLowerCase();
        }
        cur = cur.parentElement;
      }
      if (typeof window.__omniResolveProfileHandle === 'function') {
        return window.__omniResolveProfileHandle() || '';
      }
    } catch (_) {}
    return '';
  }

  function isBlockButtonElement(el) {
    if (!el || el.disabled) return false;
    try {
      if (el.getAttribute('aria-disabled') === 'true') return false;
      if (el.closest('nav')) return false;
      var labels = readElementLabels(el);
      if (labels.text && NON_BLOCK_RE.test(labels.text)) return false;
      if (labels.aria && NON_BLOCK_RE.test(labels.aria)) return false;
      if (labels.text && labels.text.length <= 24 && EXACT_BLOCK_CONFIRM_RE.test(labels.text)) {
        return true;
      }
    } catch (_) {}
    return false;
  }

  function captureBlockFollowContext(btn, clickedHandle) {
    try {
      var now = Date.now();
      var h = clickedHandle || '';
      var state = null;
      var curProfile = (typeof window.__omniResolveProfileHandle === 'function')
        ? String(window.__omniResolveProfileHandle() || '').trim().toLowerCase()
        : '';
      if (!h && curProfile) h = curProfile;
      if (h && typeof window.__omniIsFollowingUser === 'function') {
        var cached = window.__omniIsFollowingUser(h, h);
        if (typeof cached === 'boolean') state = cached;
      }
      if (state === null) {
        var row = btn && btn.closest ? btn.closest('[data-omni-ff-row]') : null;
        if (row) {
          state = detectDomFollowingInScope(row, false);
        }
      }
      if (state === null && curProfile && (!h || h === curProfile)) {
        state = detectProfileDomFollowingState();
      }
      if (state !== null) {
        lastBlockFollowContext = { handle: h, isFollowing: state, ts: now };
      }
    } catch (_) {}
  }

  function mayOpenBlockMenu(el) {
    if (!el || el.tagName === 'A') return false;
    try {
      if (el.getAttribute('aria-haspopup') || el.getAttribute('role') === 'menuitem') return true;
      var aria = (el.getAttribute('aria-label') || '') + ' ' + (el.getAttribute('title') || '');
      if (/(?:オプション|その他|メニュー|ブロック|詳細|more|options|menu|block|action|ellipsis|\.{3}|…|⋯|⋮)/i.test(aria)) {
        return true;
      }
      var txt = (el.textContent || '').trim();
      if (!txt) return true; // アイコンのみの「…」ボタン等
      if (txt.length <= 24 && /(?:オプション|その他|メニュー|ブロック|more|options|menu|block|\.{3}|…|⋯|⋮)/i.test(txt)) {
        return true;
      }
    } catch (_) {}
    return false;
  }

  document.addEventListener('click', function(e) {
    try {
      if (e && (e.isTrusted === false || e.button !== 0 || e.ctrlKey || e.metaKey)) return;
      bumpUserInteraction(false);
      var clickInteractionId = currentInteractionId();
      var target = e.target;
      if (!target) return;
      if (target.nodeType !== 1) target = target.parentElement;
      if (!target || typeof target.closest !== 'function') return;
      var btn = target.closest('button, [role="button"], [role="menuitem"], a');
      if (!btn) return;

      var clickedAt = Date.now();
      var isFollowBtn = isFollowButtonElement(btn);
      var isUnfollowBtn = !isFollowBtn && isUnfollowButtonElement(btn);
      var isBlockBtn = !isFollowBtn && !isUnfollowBtn && isBlockButtonElement(btn);
      var isMenuTrigger = !isFollowBtn && !isUnfollowBtn && !isBlockBtn && mayOpenBlockMenu(btn);
      var clickedHandle = (isFollowBtn || isUnfollowBtn || isBlockBtn || isMenuTrigger)
        ? extractHandleNearButton(btn)
        : '';

      if (isFollowBtn || isUnfollowBtn || isMenuTrigger || (isBlockBtn && !btn.closest('[role="dialog"], [role="alertdialog"]'))) {
        captureBlockFollowContext(btn, clickedHandle);
      }
      if (!isFollowBtn && !isUnfollowBtn && !isBlockBtn) {
        if (clickedHandle) {
          lastClickedTargetHandle = clickedHandle;
          lastClickedTargetAt = clickedAt;
        }
        return;
      }

      if (clickedHandle) {
        lastClickedTargetHandle = clickedHandle;
        lastClickedTargetAt = clickedAt;
      }
      var hadDialog = !!document.querySelector('[role="dialog"], [role="alertdialog"]');
      var initialLabels = readElementLabels(btn);

      if (isBlockBtn) {
        var wasFollowingAtClick = isTargetFollowedForBlock(clickedHandle, clickedHandle);
        if (inDialog && wasFollowingAtClick) {
          var bst = states.block;
          var ustB = states.unfollow;
          setTimeout(function() {
            try {
              if (bst.inFlight > 0 || ustB.inFlight > 0 ||
                  bst.lastNetworkStartAt >= clickedAt - 300 ||
                  bst.lastNetworkAt >= clickedAt - 300 ||
                  ustB.lastNetworkStartAt >= clickedAt - 300 ||
                  ustB.lastNetworkAt >= clickedAt - 300 ||
                  ustB.lastAnyEmitAt >= clickedAt - 300) {
                return;
              }
              if (isElementHidden(btn)) {
                handleBlockCompleted('dom', clickedHandle, clickInteractionId, true, clickedHandle);
              }
            } catch (_) {}
          }, 1000);
        }
        return;
      }

      var domDelayMs = detectCurrentService() === 'bluesky' ? 1400 : 1000;
      var clickedKey = canonicalizeTargetKey(clickedHandle, '');

      if (isFollowBtn) {
        var fst = states.follow;
        setTimeout(function() {
          try {
            var nowCheck = Date.now();
            if (clickInteractionId > 0 && (fst.emittedInteractions[clickInteractionId] || fst.interactionNetworkStarted[clickInteractionId])) {
              return;
            }
            if (pendingAsyncAtproto > 0 || lastAsyncAtprotoAt >= clickedAt - 200) {
              return;
            }
            if (clickedKey) {
              if ((fst.inFlightTargets[clickedKey] || 0) > 0) return;
              if (fst.recentTargetKeys[clickedKey] && nowCheck - fst.recentTargetKeys[clickedKey] < 5000) return;
            } else if (fst.inFlight > 0 ||
                fst.lastNetworkStartAt >= clickedAt - 300 ||
                fst.lastNetworkAt >= clickedAt - 300 ||
                fst.lastAnyEmitAt >= clickedAt - 300) {
              return;
            }
            if (!hadDialog) {
              var dlg = document.querySelector('[role="dialog"]');
              if (dlg) {
                var dlgBtns = dlg.querySelectorAll('button, [role="button"]');
                for (var i = 0; i < dlgBtns.length; i++) {
                  if (dlgBtns[i] !== btn && isFollowButtonElement(dlgBtns[i])) {
                    return;
                  }
                }
              }
            }
            if (isElementHidden(btn)) {
              emitRelation('follow', 'dom', clickedHandle, clickInteractionId);
              return;
            }
            if (btn.getAttribute('aria-pressed') === 'true') {
              emitRelation('follow', 'dom', clickedHandle, clickInteractionId);
              return;
            }
            var after = readElementLabels(btn);
            if ((after.text && POST_FOLLOW_STATE_RE.test(after.text)) ||
                (after.aria && POST_FOLLOW_STATE_RE.test(after.aria))) {
              emitRelation('follow', 'dom', clickedHandle, clickInteractionId);
              return;
            }
            if ((after.text !== initialLabels.text || after.aria !== initialLabels.aria) &&
                !isFollowButtonElement(btn)) {
              emitRelation('follow', 'dom', clickedHandle, clickInteractionId);
            }
          } catch (_) {}
        }, domDelayMs);
      } else if (isUnfollowBtn) {
        var ust = states.unfollow;
        var isConfirmBtn = inDialog && CONFIRM_UNFOLLOW_TEXT_RE.test(initialLabels.text || '');
        setTimeout(function() {
          try {
            var nowCheckU = Date.now();
            if (clickInteractionId > 0 && (ust.emittedInteractions[clickInteractionId] || ust.interactionNetworkStarted[clickInteractionId])) {
              return;
            }
            if (pendingAsyncAtproto > 0 || lastAsyncAtprotoAt >= clickedAt - 200) {
              return;
            }
            if (clickedKey) {
              if ((ust.inFlightTargets[clickedKey] || 0) > 0) return;
              if (ust.recentTargetKeys[clickedKey] && nowCheckU - ust.recentTargetKeys[clickedKey] < 5000) return;
            } else if (ust.inFlight > 0 ||
                ust.lastNetworkStartAt >= clickedAt - 300 ||
                ust.lastNetworkAt >= clickedAt - 300 ||
                ust.lastAnyEmitAt >= clickedAt - 300) {
              return;
            }
            if (!hadDialog) {
              var dlg2 = document.querySelector('[role="dialog"]');
              if (dlg2) {
                return;
              }
            }
            if (isConfirmBtn && isElementHidden(btn)) {
              emitRelation('unfollow', 'dom', clickedHandle, clickInteractionId);
              return;
            }
            var afterU = readElementLabels(btn);
            if ((afterU.text && EXACT_FOLLOW_TEXT_RE.test(afterU.text)) ||
                (!afterU.text && afterU.aria && ARIA_FOLLOW_RE.test(afterU.aria))) {
              emitRelation('unfollow', 'dom', clickedHandle, clickInteractionId);
            }
          } catch (_) {}
        }, domDelayMs);
      }
    } catch (_) {}
  }, true);
})();"#;

/// 全SNS（Instagram / Threads / Bluesky / TikTok / Mastodon / Misskey / mixi2 / Facebook / pixiv 等およびカスタムSNS）で
/// 表示されたアカウントに対し、ページ遷移なしで以下をインライン可視化するスクリプト:
/// - 相互フォロー判定（⇄ 相互 / → 片思い / ← フォロワー）
/// - フォロー数・フォロワー数・投稿数・非公開状態
/// - フォロー中の方がフォロワーより多いユーザー（following > followers）の強調色分け
/// またログイン中アカウント自身のハンドルと実フォロー数・フォロワー数もホストへ通知する。
pub const PROFILE_STATS_JS: &str = r#"(function() {
  if (window !== window.top) return;
  if (window.__omniProfileStatsInstalled) return;
  window.__omniProfileStatsInstalled = true;

  var __OMNI_TOKEN__ = "__OMNI_BRIDGE_TOKEN__";
  var __omniPostMessage = (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function')
    ? window.chrome.webview.postMessage.bind(window.chrome.webview)
    : null;

  var host = (window.location && window.location.hostname || '').toLowerCase();
  if (!host || host === 'localhost' || host === '127.0.0.1') return;

  // 認証・メール・決済系ホストでは動作させない
  if (/^(?:mail|accounts|login|auth|oauth|sso|id|signin|signup|checkout|pay)\./i.test(host) ||
      /(?:^|\.)(?:google\.com|googleapis\.com|gstatic\.com|appleid\.apple\.com|microsoftonline\.com|live\.com|recaptcha\.net|hcaptcha\.com|stripe\.com|paypal\.com|cloudflare\.com)$/i.test(host)) {
    return;
  }

  function detectPlatform(h) {
    if (h === 'instagram.com' || h.endsWith('.instagram.com')) return 'instagram';
    if (h === 'threads.com' || h.endsWith('.threads.com') || h === 'threads.net' || h.endsWith('.threads.net')) return 'threads';
    if (h === 'bsky.app' || h.endsWith('.bsky.app')) return 'bluesky';
    if (h === 'tiktok.com' || h.endsWith('.tiktok.com')) return 'tiktok';
    if (h === 'facebook.com' || h.endsWith('.facebook.com') || h === 'messenger.com' || h.endsWith('.messenger.com')) return 'facebook';
    if (h === 'mixi.social' || h.endsWith('.mixi.social')) return 'mixi2';
    if (h === 'mixi.jp' || h.endsWith('.mixi.jp')) return 'mixi';
    if (h === 'reddit.com' || h.endsWith('.reddit.com')) return 'reddit';
    if (/(?:^|\.)pinterest\.[a-z.]+$/i.test(h)) return 'pinterest';
    if (h === 'tumblr.com' || h.endsWith('.tumblr.com')) return 'tumblr';
    if (h === 'weibo.com' || h.endsWith('.weibo.com') || h === 'weibo.cn' || h.endsWith('.weibo.cn')) return 'weibo';
    if (h === 'vk.com' || h.endsWith('.vk.com')) return 'vk';
    if (h === 'pixiv.net' || h.endsWith('.pixiv.net')) return 'pixiv';
    if (h === 'twitch.tv' || h.endsWith('.twitch.tv')) return 'twitch';
    if (h === 'linkedin.com' || h.endsWith('.linkedin.com')) return 'linkedin';
    if (h === 'behance.net' || h.endsWith('.behance.net')) return 'behance';
    if (h === 'dribbble.com' || h.endsWith('.dribbble.com')) return 'dribbble';
    if (h === 'deviantart.com' || h.endsWith('.deviantart.com')) return 'deviantart';
    if (h === 'ameblo.jp' || h.endsWith('.ameblo.jp') || h === 'ameba.jp' || h.endsWith('.ameba.jp')) return 'ameba';
    if (h === 'x.com' || h.endsWith('.x.com') || h === 'twitter.com' || h.endsWith('.twitter.com')) return 'x';
    if (/mastodon|mstdn|pawoo\.net|fedibird\.com|baraag\.net/i.test(h)) return 'mastodon';
    if (/misskey/i.test(h)) return 'misskey';
    return 'generic';
  }

  var platform = detectPlatform(host);
  var isChatOnlyPlatform = /(?:^|\.)(?:discord\.com|telegram\.org|whatsapp\.com|slack\.com|teams\.microsoft\.com|chatwork\.com|element\.io|steamcommunity\.com|tinder\.com|bumble\.com|okcupid\.com|badoo\.com|pof\.com)$/i.test(host);

  var RESERVED_SEGMENTS = {
    explore: 1, direct: 1, reels: 1, reel: 1, p: 1, tv: 1, stories: 1, accounts: 1,
    about: 1, legal: 1, developer: 1, developers: 1, settings: 1, search: 1, activity: 1,
    notifications: 1, messages: 1, messaging: 1, home: 1, login: 1, signup: 1, hashtag: 1, tags: 1,
    profile: 1, profiles: 1, lists: 1, feeds: 1, moderation: 1, post: 1, posts: 1, intent: 1, challenge: 1,
    privacy: 1, terms: 1, help: 1, support: 1, download: 1, apps: 1, api: 1, graphql: 1,
    web: 1, static: 1, assets: 1, following: 1, followers: 1, saved: 1, tagged: 1,
    channel: 1, audio: 1, locations: 1, directory: 1, nametag: 1, session: 1, oauth: 1,
    watch: 1, video: 1, videos: 1, live: 1, groups: 1, marketplace: 1, events: 1, pages: 1,
    friends: 1, bookmarks: 1, discover: 1, trending: 1, topics: 1, news: 1, jobs: 1,
    feed: 1, inbox: 1, chat: 1, channels: 1, community: 1, communities: 1, notes: 1,
    my: 1, me: 1, dashboard: 1, create: 1, edit: 1, upload: 1, share: 1, status: 1,
    artworks: 1, novels: 1, manga: 1, illustrations: 1, ranking: 1, contest: 1,
    shots: 1, galleries: 1, projects: 1, work: 1, hire: 1, pro: 1, premium: 1,
    r: 1, comments: 1, submit: 1, wiki: 1, prefs: 1, im: 1, photo: 1, photos: 1, music: 1
  };

  var CACHE_KEY = 'omnisns_ff_cache_v3_' + platform + '_' + host.replace(/[^a-z0-9.-]/g, '');
  var REL_SET_KEY = 'omnisns_rel_sets_v1_' + platform + '_' + host.replace(/[^a-z0-9.-]/g, '');
  var FOLLOWED_AT_KEY = 'omnisns_followed_at_v1_' + platform + '_' + host.replace(/[^a-z0-9.-]/g, '');
  var FOLLOW_HISTORY_KEY = 'omnisns_follow_history_v1_' + platform + '_' + host.replace(/[^a-z0-9.-]/g, '');
  var CACHE_TTL_MS = 6 * 60 * 60 * 1000;
  var FOLLOWED_AT_TTL_MS = 180 * 24 * 60 * 60 * 1000;
  var MAX_CACHE_ENTRIES = 800;
  var MAX_FOLLOWED_AT_ENTRIES = 3000;
  var MAX_FOLLOW_HISTORY_ENTRIES = 3000;
  var statsMap = Object.create(null);
  var followedAtMap = Object.create(null);
  var selfFollowHistoryMap = Object.create(null);
  var otherFollowHistoryMap = Object.create(null);
  var outgoingRequestMap = Object.create(null);
  var followHistoryShared = true;
  var fhHostHydrated = false;
  var fhPendingReport = Object.create(null);
  var fhReportTimer = null;
  var fhLocalPersistTimer = null;
  var userIdMap = Object.create(null);
  var idToHandleMap = Object.create(null);
  var followRkeyMap = Object.create(null);
  var privateMap = Object.create(null);
  var failedMap = Object.create(null);
  var inFlight = Object.create(null);
  var relQueriedMap = Object.create(null);
  var selfFollowersSet = Object.create(null);
  var selfFollowingSet = Object.create(null);
  var queue = [];
  var queuedSet = Object.create(null);
  var activeWorkers = 0;
  var igConcurrency = 2;
  var queueStartTimer = null;
  var relBatchTimer = null;
  var relBatchRunning = false;
  var backoffUntil = 0;
  var consecutiveFailures = 0;
  var preferredIgRoute = '';
  var routeFailCount = Object.create(null);
  var deadRouteUntil = Object.create(null);
  var selfHandle = '';
  var selfDid = '';
  var selfIdFetchLastAt = 0;
  var selfDidFetchStarted = false;
  var lastPostedIdentityKey = '';
  var persistTimer = null;
  var relSetPersistTimer = null;
  var renderTimer = null;
  var appliedThemeMode = '';
  var pageBooted = false;
  var lastScrollScanAt = 0;

  function getFollowHistoryPlatformKey() {
    var h = host.replace(/\.+$/, '');
    if (h === 'instagram.com' || h.endsWith('.instagram.com')) return 'instagram';
    if (h === 'threads.com' || h.endsWith('.threads.com') || h === 'threads.net' || h.endsWith('.threads.net')) return 'threads';
    if (h === 'bsky.app' || h.endsWith('.bsky.app')) return 'bluesky';
    if (h === 'tiktok.com' || h.endsWith('.tiktok.com')) return 'tiktok';
    if (h === 'facebook.com' || h.endsWith('.facebook.com') || h === 'messenger.com' || h.endsWith('.messenger.com')) return 'facebook';
    if (h === 'mixi.social' || h.endsWith('.mixi.social')) return 'mixi2';
    if (h === 'mixi.jp' || h.endsWith('.mixi.jp')) return 'mixi';
    if (h === 'reddit.com' || h.endsWith('.reddit.com')) return 'reddit';
    if (/(?:^|\.)pinterest\.[a-z.]+$/i.test(h)) return 'pinterest';
    if (h === 'tumblr.com' || h.endsWith('.tumblr.com')) return 'tumblr';
    if (h === 'weibo.com' || h.endsWith('.weibo.com') || h === 'weibo.cn' || h.endsWith('.weibo.cn')) return 'weibo';
    if (h === 'vk.com' || h.endsWith('.vk.com')) return 'vk';
    if (h === 'pixiv.net' || h.endsWith('.pixiv.net')) return 'pixiv';
    if (h === 'twitch.tv' || h.endsWith('.twitch.tv')) return 'twitch';
    if (h === 'linkedin.com' || h.endsWith('.linkedin.com')) return 'linkedin';
    if (h === 'behance.net' || h.endsWith('.behance.net')) return 'behance';
    if (h === 'dribbble.com' || h.endsWith('.dribbble.com')) return 'dribbble';
    if (h === 'deviantart.com' || h.endsWith('.deviantart.com')) return 'deviantart';
    if (h === 'ameblo.jp' || h.endsWith('.ameblo.jp') || h === 'ameba.jp' || h.endsWith('.ameba.jp')) return 'ameba';
    if (h === 'x.com' || h.endsWith('.x.com') || h === 'twitter.com' || h.endsWith('.twitter.com')) return 'x';
    var safeHost = h.replace(/[^a-z0-9.-]/g, '').slice(0, 64);
    return safeHost ? ('host:' + safeHost) : '';
  }

  function postFollowHistoryMessage(type, payload) {
    try {
      var poster = __omniPostMessage || (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function' ? window.chrome.webview.postMessage.bind(window.chrome.webview) : null);
      if (poster) {
        poster(JSON.stringify(Object.assign({ token: __OMNI_TOKEN__, type: type }, payload || {})));
        return true;
      }
    } catch (_) {}
    return false;
  }

  var accountFilterConfig = {
    enabled: false,
    minFollowing: null,
    maxFollowing: null,
    minFollowers: null,
    maxFollowers: null,
    minOnewayHours: null,
    maxOnewayHours: null
  };
  var afLastStateKey = '';
  var afActiveContextKey = '';
  var afPulseInProgress = false;
  var afAutoFetching = false;
  var afLastPulseAt = 0;
  var afEmptyPulseCount = 0;
  var afReachedEnd = false;
  var afCooldownTimer = null;
  var afLastUserScrollAt = 0;
  var afApiBatchSeq = 0;
  var AF_MIN_VISIBLE_MATCHES = 12;
  var AF_PULSE_COOLDOWN_MS = 900;
  var AF_MAX_EMPTY_PULSES = 5;

  function isAccountFilterActive() {
    if (!accountFilterConfig || !accountFilterConfig.enabled) return false;
    return accountFilterConfig.minFollowing !== null ||
      accountFilterConfig.maxFollowing !== null ||
      accountFilterConfig.minFollowers !== null ||
      accountFilterConfig.maxFollowers !== null ||
      accountFilterConfig.minOnewayHours !== null ||
      accountFilterConfig.maxOnewayHours !== null;
  }

  function extractFetchUrl(input) {
    try {
      if (typeof input === 'string') return input;
      if (!input) return '';
      if (typeof URL !== 'undefined' && input instanceof URL) return input.href || String(input);
      if (typeof input === 'object') {
        if (typeof input.url === 'string' && input.url) return input.url;
        if (typeof input.href === 'string' && input.href) return input.href;
        if (typeof input.toString === 'function') {
          var s = String(input);
          if (s && s !== '[object Object]' && s !== '[object Request]') return s;
        }
      }
    } catch (_) {}
    return '';
  }

  function stripInvisibleChars(s) {
    return String(s || '').replace(/[\u200B-\u200F\u202A-\u202E\u2066-\u2069\uFEFF]/g, '');
  }

  var capturedHeaders = Object.create(null);
  var capturedProfileGql = null;
  var capturedMisskeyToken = '';

  function runWhenIdle(fn, timeoutMs) {
    if (typeof window.requestIdleCallback === 'function') {
      window.requestIdleCallback(fn, { timeout: timeoutMs || 600 });
    } else {
      setTimeout(fn, 16);
    }
  }

  function injectInstagramPreconnects() {
    if (platform !== 'instagram') return;
    try {
      var head = document.head || document.documentElement;
      if (!head || document.getElementById('omni-ig-preconnect')) return;
      var hosts = ['https://static.cdninstagram.com', 'https://scontent.cdninstagram.com', 'https://i.instagram.com'];
      for (var i = 0; i < hosts.length; i++) {
        var link = document.createElement('link');
        if (i === 0) link.id = 'omni-ig-preconnect';
        link.rel = 'preconnect';
        link.href = hosts[i];
        link.crossOrigin = 'anonymous';
        head.appendChild(link);
      }
    } catch (_) {}
  }

  function getCookieValue(name) {
    try {
      var cookies = document.cookie ? document.cookie.split(';') : [];
      var prefix = name + '=';
      for (var i = 0; i < cookies.length; i++) {
        var c = cookies[i].trim();
        if (c.indexOf(prefix) === 0) {
          return decodeURIComponent(c.slice(prefix.length));
        }
      }
    } catch (_) {}
    return '';
  }

  function getStorage() {
    try {
      if (window.localStorage) return window.localStorage;
    } catch (_) {}
    try {
      if (window.sessionStorage) return window.sessionStorage;
    } catch (_) {}
    return null;
  }

  function loadCache() {
    try {
      var st = getStorage();
      if (!st) return;
      var raw = st.getItem(CACHE_KEY);
      if (raw) {
        var parsed = JSON.parse(raw);
        if (parsed && typeof parsed === 'object') {
          var now = Date.now();
          for (var k in parsed) {
            var e = parsed[k];
            if (e && typeof e === 'object' && now - (e.ts || 0) < CACHE_TTL_MS) {
              statsMap[k] = {
                followers: typeof e.followers === 'number' ? e.followers : null,
                following: typeof e.following === 'number' ? e.following : null,
                posts: typeof e.posts === 'number' ? e.posts : null,
                isPrivate: typeof e.isPrivate === 'boolean' ? e.isPrivate : null,
                iFollow: typeof e.iFollow === 'boolean' ? e.iFollow : null,
                followsMe: typeof e.followsMe === 'boolean' ? e.followsMe : null,
                ts: e.ts || now
              };
              if (typeof e.isPrivate === 'boolean') privateMap[k] = e.isPrivate;
            }
          }
        }
      }
      var rawSets = st.getItem(REL_SET_KEY);
      if (rawSets) {
        var ps = JSON.parse(rawSets);
        if (ps && typeof ps === 'object') {
          if (Array.isArray(ps.followers)) {
            for (var fi = 0; fi < ps.followers.length; fi++) selfFollowersSet[ps.followers[fi]] = true;
          }
          if (Array.isArray(ps.following)) {
            for (var gi = 0; gi < ps.following.length; gi++) selfFollowingSet[ps.following[gi]] = true;
          }
        }
      }
      loadFollowedAtFromStorage(st);
      loadFollowHistoryFromStorage(st);
    } catch (_) {}
  }

  function loadFollowedAtFromStorage(st) {
    try {
      var store = st || getStorage();
      if (!store) return;
      var raw = store.getItem(FOLLOWED_AT_KEY);
      if (!raw) return;
      var parsed = JSON.parse(raw);
      if (!parsed || typeof parsed !== 'object') return;
      var now = Date.now();
      var nextMap = Object.create(null);
      for (var k in parsed) {
        var ts = parsed[k];
        if (typeof ts === 'number' && isFinite(ts) && ts > 0 && now - ts < FOLLOWED_AT_TTL_MS) {
          nextMap[k] = ts;
        }
      }
      followedAtMap = nextMap;
    } catch (_) {}
  }

  function loadFollowHistoryFromStorage(st) {
    try {
      var store = st || getStorage();
      if (!store) return;
      var raw = store.getItem(FOLLOW_HISTORY_KEY);
      if (!raw) return;
      var parsed = JSON.parse(raw);
      if (!parsed || typeof parsed !== 'object') return;
      for (var k in parsed) {
        var v = parsed[k];
        var ts = 0;
        var s = 'f';
        if (Array.isArray(v)) {
          ts = Number(v[0]) || 0;
          s = v[1] === 'r' ? 'r' : 'f';
        } else if (v && typeof v === 'object') {
          ts = Number(v.ts) || 0;
          s = v.s === 'r' ? 'r' : 'f';
        } else if (typeof v === 'number') {
          ts = v;
        }
        if (ts > 0) {
          var tsMs = ts < 10000000000 ? ts * 1000 : ts;
          var prev = selfFollowHistoryMap[k];
          if (!prev || tsMs > prev.ts) {
            selfFollowHistoryMap[k] = { ts: tsMs, s: s };
          }
        }
      }
    } catch (_) {}
  }

  function schedulePersistFollowHistoryLocal() {
    if (fhLocalPersistTimer) return;
    fhLocalPersistTimer = setTimeout(function() {
      fhLocalPersistTimer = null;
      try {
        var st = getStorage();
        if (!st) return;
        var keys = Object.keys(selfFollowHistoryMap);
        if (keys.length > MAX_FOLLOW_HISTORY_ENTRIES) {
          keys.sort(function(a, b) { return (selfFollowHistoryMap[b].ts || 0) - (selfFollowHistoryMap[a].ts || 0); });
          var trimmed = Object.create(null);
          for (var i = 0; i < MAX_FOLLOW_HISTORY_ENTRIES; i++) trimmed[keys[i]] = selfFollowHistoryMap[keys[i]];
          selfFollowHistoryMap = trimmed;
          keys = Object.keys(selfFollowHistoryMap);
        }
        var packed = Object.create(null);
        for (var j = 0; j < keys.length; j++) {
          var h = keys[j];
          var rec = selfFollowHistoryMap[h];
          packed[h] = [Math.floor((rec.ts || 0) / 1000), rec.s === 'r' ? 'r' : 'f'];
        }
        st.setItem(FOLLOW_HISTORY_KEY, JSON.stringify(packed));
      } catch (_) {}
    }, 600);
  }

  function flushFollowHistoryReports() {
    fhReportTimer = null;
    var keys = Object.keys(fhPendingReport);
    if (!keys.length) return;
    var chunkSize = 32;
    var batch = [];
    for (var i = 0; i < keys.length && batch.length < chunkSize; i++) {
      var k = keys[i];
      batch.push(fhPendingReport[k]);
      delete fhPendingReport[k];
    }
    if (batch.length > 0) {
      postFollowHistoryMessage('omnisns:follow-history-record', { targets: batch });
    }
    if (Object.keys(fhPendingReport).length > 0) {
      fhReportTimer = setTimeout(flushFollowHistoryReports, 120);
    }
  }

  function queueFollowHistoryReport(handle, tsMs, status, force) {
    if (!handle) return;
    var tsSecs = Math.floor((tsMs || Date.now()) / 1000);
    var s = status === 'r' ? 'r' : 'f';
    var prev = fhPendingReport[handle];
    fhPendingReport[handle] = {
      handle: handle,
      ts: prev ? Math.max(prev.ts, tsSecs) : tsSecs,
      status: s,
      force: !!(force || (prev && prev.force))
    };
    var delay = force ? 80 : 420;
    if (fhReportTimer) {
      if (force) {
        clearTimeout(fhReportTimer);
        fhReportTimer = setTimeout(flushFollowHistoryReports, delay);
      }
      return;
    }
    fhReportTimer = setTimeout(flushFollowHistoryReports, delay);
  }

  function rememberFollowHistory(rawHandle, status, force, tsMs) {
    var h = normalizeHandle(rawHandle);
    if (!h || h === selfHandle) return;
    var s = (status === 'r' || status === 'requested') ? 'r' : 'f';
    var stamp = (typeof tsMs === 'number' && isFinite(tsMs) && tsMs > 0) ? Math.floor(tsMs) : Date.now();
    var prev = selfFollowHistoryMap[h];
    var changed = !prev || prev.s !== s || (!!force && stamp > prev.ts);
    if (!changed) return;
    selfFollowHistoryMap[h] = {
      ts: prev ? Math.max(prev.ts, stamp) : stamp,
      s: s
    };
    schedulePersistFollowHistoryLocal();
    queueFollowHistoryReport(h, selfFollowHistoryMap[h].ts, s, !!force);
    scheduleRenderBadges(force ? 50 : 140);
  }

  function getFollowHistoryEntry(rawHandle) {
    if (!rawHandle || rawHandle === selfHandle) return null;
    var h = rawHandle;
    var alias = idToHandleMap[h] || '';
    var did = userIdMap[h] ? String(userIdMap[h]).toLowerCase() : '';
    var selfRec = selfFollowHistoryMap[h] || (alias && selfFollowHistoryMap[alias]) || (did && selfFollowHistoryMap[did]) || null;
    var otherRec = followHistoryShared
      ? (otherFollowHistoryMap[h] || (alias && otherFollowHistoryMap[alias]) || (did && otherFollowHistoryMap[did]) || null)
      : null;
    var pendingReq = !!(outgoingRequestMap[h] || (alias && outgoingRequestMap[alias]) || (did && outgoingRequestMap[did]));
    if (!selfRec && !otherRec && !pendingReq) return null;
    return { self: selfRec, other: otherRec, pendingRequest: pendingReq };
  }

  function formatHistoryDateCompact(tsMs) {
    try {
      if (typeof tsMs !== 'number' || !isFinite(tsMs) || tsMs <= 0) return '';
      var d = new Date(tsMs);
      var pad2 = function(n) { return n < 10 ? '0' + n : String(n); };
      return (d.getMonth() + 1) + '/' + d.getDate() + ' ' + pad2(d.getHours()) + ':' + pad2(d.getMinutes());
    } catch (_) {
      return '';
    }
  }

  function mergeHistoryEntriesFromHost(targetMap, rawObj, includeAccounts) {
    if (!rawObj || typeof rawObj !== 'object') return;
    var ks = Object.keys(rawObj);
    for (var i = 0; i < ks.length; i++) {
      var h = ks[i];
      var item = rawObj[h];
      if (!Array.isArray(item) || item.length < 1) continue;
      var tsNum = Number(item[0]) || 0;
      if (tsNum <= 0) continue;
      var tsMs = tsNum < 10000000000 ? tsNum * 1000 : tsNum;
      var s = item[1] === 'r' ? 'r' : 'f';
      if (includeAccounts) {
        var accs = Array.isArray(item[2]) ? item[2].slice(0, 3) : [];
        targetMap[h] = { ts: tsMs, s: s, accounts: accs };
      } else {
        targetMap[h] = { ts: tsMs, s: s };
      }
    }
  }

  window.__omniFollowHistoryApply = function(payload) {
    try {
      if (!payload || typeof payload !== 'object') return;
      var curKey = getFollowHistoryPlatformKey();
      var pKey = typeof payload.platformKey === 'string' ? payload.platformKey : '';
      if (!payload.cleared && pKey && curKey && pKey !== curKey) return;

      followHistoryShared = payload.shared !== false;
      var wasHydrated = fhHostHydrated;
      fhHostHydrated = true;

      if (payload.cleared) {
        selfFollowHistoryMap = Object.create(null);
        otherFollowHistoryMap = Object.create(null);
        try {
          var st = getStorage();
          if (st) st.removeItem(FOLLOW_HISTORY_KEY);
        } catch (_) {}
      }

      var nextSelf = Object.create(null);
      mergeHistoryEntriesFromHost(nextSelf, payload.self, false);

      // 初回ハイドレーション時、ローカルにだけ残っている履歴があればホストへ補完送信する
      if (!payload.cleared && !wasHydrated) {
        var localKeys = Object.keys(selfFollowHistoryMap);
        for (var i = 0; i < localKeys.length; i++) {
          var lk = localKeys[i];
          var lrec = selfFollowHistoryMap[lk];
          if (!nextSelf[lk]) {
            nextSelf[lk] = lrec;
            queueFollowHistoryReport(lk, lrec.ts, lrec.s, false);
          } else if (lrec.ts > nextSelf[lk].ts) {
            nextSelf[lk] = lrec;
          }
        }
      }
      selfFollowHistoryMap = nextSelf;

      var nextOther = Object.create(null);
      if (followHistoryShared) {
        mergeHistoryEntriesFromHost(nextOther, payload.other, true);
      }
      otherFollowHistoryMap = nextOther;
      if (!payload.cleared) {
        schedulePersistFollowHistoryLocal();
      }
      scheduleRenderBadges(40);
    } catch (_) {}
  };

  window.__omniFollowHistoryDelta = function(payload) {
    try {
      if (!payload || typeof payload !== 'object') return;
      var curKey = getFollowHistoryPlatformKey();
      var pKey = typeof payload.platformKey === 'string' ? payload.platformKey : '';
      if (pKey && curKey && pKey !== curKey) return;

      followHistoryShared = payload.shared !== false;
      if (payload.self && typeof payload.self === 'object') {
        mergeHistoryEntriesFromHost(selfFollowHistoryMap, payload.self, false);
        schedulePersistFollowHistoryLocal();
      }
      if (followHistoryShared) {
        if (payload.other && typeof payload.other === 'object') {
          mergeHistoryEntriesFromHost(otherFollowHistoryMap, payload.other, true);
        }
      } else {
        otherFollowHistoryMap = Object.create(null);
      }
      scheduleRenderBadges(50);
    } catch (_) {}
  };

  window.__omniGetFollowHistoryEntry = function(handle) {
    return getFollowHistoryEntry(normalizeHandle(handle || '') || String(handle || '').trim().toLowerCase());
  };

  function persistFollowedAtNow() {
    try {
      var st = getStorage();
      if (!st) return;
      var keys = Object.keys(followedAtMap);
      if (keys.length > MAX_FOLLOWED_AT_ENTRIES) {
        keys.sort(function(a, b) { return (followedAtMap[b] || 0) - (followedAtMap[a] || 0); });
        var trimmed = Object.create(null);
        for (var i = 0; i < MAX_FOLLOWED_AT_ENTRIES; i++) trimmed[keys[i]] = followedAtMap[keys[i]];
        followedAtMap = trimmed;
      }
      st.setItem(FOLLOWED_AT_KEY, JSON.stringify(followedAtMap));
    } catch (_) {}
  }

  function rememberFollowedAt(handle, ts) {
    if (!handle || handle === selfHandle) return;
    var stamp = typeof ts === 'number' && isFinite(ts) && ts > 0 ? Math.floor(ts) : Date.now();
    followedAtMap[handle] = stamp;
    persistFollowedAtNow();
  }

  function getFollowedAtTs(handle) {
    if (!handle) return 0;
    var ts = followedAtMap[handle];
    if (typeof ts === 'number' && isFinite(ts) && ts > 0) return ts;
    var alias = idToHandleMap[handle] || '';
    if (alias) {
      ts = followedAtMap[alias];
      if (typeof ts === 'number' && isFinite(ts) && ts > 0) return ts;
    }
    var did = userIdMap[handle] ? String(userIdMap[handle]).toLowerCase() : '';
    if (did) {
      ts = followedAtMap[did];
      if (typeof ts === 'number' && isFinite(ts) && ts > 0) return ts;
    }
    return 0;
  }

  function forgetFollowedAt(handle) {
    if (!handle) return;
    var removed = false;
    if (followedAtMap[handle]) {
      delete followedAtMap[handle];
      removed = true;
    }
    var alias = idToHandleMap[handle] || '';
    if (alias && followedAtMap[alias]) {
      delete followedAtMap[alias];
      removed = true;
    }
    var did = userIdMap[handle] ? String(userIdMap[handle]).toLowerCase() : '';
    if (did && followedAtMap[did]) {
      delete followedAtMap[did];
      removed = true;
    }
    if (removed) persistFollowedAtNow();
  }

  function formatOnewayElapsedCompact(followedTs) {
    if (typeof followedTs !== 'number' || !isFinite(followedTs) || followedTs <= 0) return '';
    var diffMs = Date.now() - followedTs;
    if (diffMs < 0) diffMs = 0;
    var totalMins = Math.floor(diffMs / 60000);
    if (totalMins < 60) return totalMins + '分';
    var totalHours = Math.floor(totalMins / 60);
    return totalHours + '時間';
  }

  function formatOnewayElapsedDetail(followedTs) {
    try {
      var d = new Date(followedTs);
      var pad2 = function(n) { return n < 10 ? '0' + n : String(n); };
      var dateStr = (d.getMonth() + 1) + '/' + d.getDate() + ' ' + pad2(d.getHours()) + ':' + pad2(d.getMinutes());
      var diffMs = Math.max(0, Date.now() - followedTs);
      var totalMins = Math.floor(diffMs / 60000);
      var hrs = Math.floor(totalMins / 60);
      var mins = totalMins % 60;
      var dur = hrs > 0 ? (hrs + '時間' + mins + '分') : (mins + '分');
      return 'フォロー日時: ' + dateStr + '（経過 ' + dur + '）';
    } catch (_) {
      return '';
    }
  }

  function schedulePersistCache() {
    if (persistTimer) return;
    persistTimer = setTimeout(function() {
      persistTimer = null;
      try {
        var st = getStorage();
        if (!st) return;
        var keys = Object.keys(statsMap);
        if (keys.length > MAX_CACHE_ENTRIES) {
          keys.sort(function(a, b) { return (statsMap[b].ts || 0) - (statsMap[a].ts || 0); });
          var trimmed = Object.create(null);
          for (var i = 0; i < MAX_CACHE_ENTRIES; i++) trimmed[keys[i]] = statsMap[keys[i]];
          statsMap = trimmed;
        }
        st.setItem(CACHE_KEY, JSON.stringify(statsMap));
      } catch (_) {}
    }, 1500);
  }

  function schedulePersistRelSets() {
    if (relSetPersistTimer) return;
    relSetPersistTimer = setTimeout(function() {
      relSetPersistTimer = null;
      try {
        var st = getStorage();
        if (!st) return;
        var followers = Object.keys(selfFollowersSet).slice(-1500);
        var following = Object.keys(selfFollowingSet).slice(-1500);
        st.setItem(REL_SET_KEY, JSON.stringify({ followers: followers, following: following }));
      } catch (_) {}
    }, 2000);
  }

  function rememberSelfFollower(handle) {
    if (!handle || handle === selfHandle) return;
    if (!selfFollowersSet[handle]) {
      selfFollowersSet[handle] = true;
      schedulePersistRelSets();
    }
  }

  function rememberSelfFollowing(handle, isFollowing) {
    if (!handle || handle === selfHandle) return;
    if (isFollowing) {
      if (!selfFollowingSet[handle]) {
        selfFollowingSet[handle] = true;
        schedulePersistRelSets();
      }
    } else if (selfFollowingSet[handle]) {
      delete selfFollowingSet[handle];
      schedulePersistRelSets();
    }
  }

  function detectDynamicPlatformFromDom() {
    if (platform !== 'generic') return;
    try {
      var gen = document.querySelector('meta[name="generator"]');
      var genContent = gen ? (gen.getAttribute('content') || '').toLowerCase() : '';
      var appName = document.querySelector('meta[name="application-name"]');
      var appContent = appName ? (appName.getAttribute('content') || '').toLowerCase() : '';
      if (genContent.indexOf('mastodon') >= 0 || document.getElementById('mastodon') ||
          document.querySelector('script#initial-state[type="application/json"]')) {
        platform = 'mastodon';
        return;
      }
      if (appContent.indexOf('misskey') >= 0 || genContent.indexOf('misskey') >= 0 ||
          document.getElementById('misskey_app') || document.querySelector('meta[name="misskey"]')) {
        platform = 'misskey';
      }
    } catch (_) {}
  }

  function isValidHandle(h) {
    if (!h || typeof h !== 'string') return false;
    var clean = stripInvisibleChars(h).replace(/^@+/, '').trim().toLowerCase();
    if (!clean || clean.length > 80) return false;
    if (RESERVED_SEGMENTS[clean]) return false;
    if (platform === 'bluesky') {
      if (clean === 'handle.invalid') return false;
      return /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]*[a-z0-9])?)+$/.test(clean) || /^did:[a-z0-9:._-]+$/.test(clean);
    }
    if (platform === 'mastodon' || platform === 'misskey') {
      return /^[a-z0-9._-]{1,40}(?:@[a-z0-9.-]+\.[a-z]{2,})?$/.test(clean);
    }
    if (platform === 'pixiv' || platform === 'weibo' || platform === 'mixi') {
      return /^[a-z0-9._-]{1,48}$/.test(clean);
    }
    if (platform === 'instagram' || platform === 'threads' || platform === 'tiktok') {
      return /^[a-z0-9._]{1,35}$/.test(clean);
    }
    return /^[a-z0-9._-]{1,48}$/.test(clean);
  }

  function normalizeHandle(h) {
    if (!h || typeof h !== 'string') return '';
    var clean = stripInvisibleChars(h).replace(/^@+/, '').trim().toLowerCase();
    return isValidHandle(clean) ? clean : '';
  }

  function bindUserId(handle, rawId) {
    if (!handle || rawId === undefined || rawId === null) return;
    var idStr = String(rawId).trim();
    if (!idStr) return;
    if (/^\d{3,24}$/.test(idStr) || /^did:[a-z0-9:._-]+$/i.test(idStr) ||
        ((platform === 'mastodon' || platform === 'misskey') && /^[a-z0-9_-]{4,36}$/i.test(idStr))) {
      var idLower = idStr.toLowerCase();
      if (handle !== idLower) {
        userIdMap[handle] = idStr;
        idToHandleMap[idStr] = handle;
        idToHandleMap[idLower] = handle;
      }
    }
  }

  function extractRkeyFromAtUri(uri) {
    if (!uri || typeof uri !== 'string') return '';
    var m = /\/app\.bsky\.graph\.follow\/([^\/?#]+)$/i.exec(uri.trim());
    return m && m[1] ? m[1].trim().toLowerCase() : '';
  }

  function decodeBlueskyTidMs(rkey) {
    if (!rkey || rkey.length !== 13) return 0;
    var alphabet = '234567abcdefghijklmnopqrstuvwxyz';
    var firstIdx = alphabet.indexOf(rkey.charAt(0));
    if (firstIdx < 0 || firstIdx > 15) return 0;
    if (alphabet.indexOf(rkey.charAt(11)) < 0 || alphabet.indexOf(rkey.charAt(12)) < 0) return 0;
    var us = 0;
    for (var i = 0; i < 11; i++) {
      var v = alphabet.indexOf(rkey.charAt(i));
      if (v < 0) return 0;
      us = us * 32 + v;
    }
    var ms = Math.floor(us / 1000);
    if (!isFinite(ms) || ms < 1640995200000 || ms > Date.now() + 86400000) return 0;
    return ms;
  }

  function bindBlueskyFollowUri(handleOrDid, uri) {
    var rkey = extractRkeyFromAtUri(uri);
    if (!rkey || !handleOrDid) return;
    var key = String(handleOrDid).trim().toLowerCase();
    var resolved = idToHandleMap[key] || normalizeHandle(key) || key;
    if (resolved) {
      followRkeyMap[rkey] = resolved;
      var tidMs = decodeBlueskyTidMs(rkey);
      if (tidMs > 0) {
        if (!followedAtMap[resolved]) {
          followedAtMap[resolved] = tidMs;
        }
        if (key && key !== resolved && !followedAtMap[key]) {
          followedAtMap[key] = tidMs;
        }
      }
    }
  }

  function resolveAliasHandle(rawHandle) {
    var h = normalizeHandle(rawHandle);
    if (!h) return '';
    if (idToHandleMap[h]) return idToHandleMap[h];
    return h;
  }

  function getStatsEntry(rawHandle) {
    if (!rawHandle) return null;
    var direct = statsMap[rawHandle];
    if (direct && hasUsableStats(direct)) return direct;
    var alias = idToHandleMap[rawHandle];
    if (alias && statsMap[alias]) {
      if (hasUsableStats(statsMap[alias]) || !direct) return statsMap[alias];
    }
    var did = userIdMap[rawHandle];
    if (did) {
      var didLower = did.toLowerCase();
      var byDid = statsMap[didLower] || statsMap[did];
      if (byDid && (hasUsableStats(byDid) || !direct)) return byDid;
    }
    return direct || null;
  }

  function formatCompactCount(n) {
    if (typeof n !== 'number' || !isFinite(n) || n < 0) return '';
    if (n >= 100000000) return (n / 100000000).toFixed(1).replace(/\.0$/, '') + '億';
    if (n >= 10000) {
      var man = n / 10000;
      return (man >= 100 ? Math.round(man).toString() : man.toFixed(1).replace(/\.0$/, '')) + '万';
    }
    return n.toLocaleString('ja-JP');
  }

  function parseHumanNumber(raw) {
    if (raw === null || raw === undefined) return null;
    if (typeof raw === 'number') return isFinite(raw) && raw >= 0 ? Math.round(raw) : null;
    var s = String(raw).replace(/,/g, '').trim();
    if (!s) return null;
    var m = /^([0-9]+(?:\.[0-9]+)?)\s*([KMB万千億])?$/i.exec(s);
    if (!m) return null;
    var val = parseFloat(m[1]);
    if (!isFinite(val)) return null;
    var unit = (m[2] || '').toUpperCase();
    if (unit === 'K' || unit === '千') val *= 1000;
    else if (unit === '万') val *= 10000;
    else if (unit === 'M') val *= 1000000;
    else if (unit === '億') val *= 100000000;
    else if (unit === 'B') val *= 1000000000;
    return Math.round(val);
  }

  function postIdentityToHost(handle, following, followers) {
    if (!handle) return;
    var key = handle + '|' + (following === null ? '' : following) + '|' + (followers === null ? '' : followers);
    if (key === lastPostedIdentityKey) return;
    lastPostedIdentityKey = key;
    try {
      var poster = __omniPostMessage || (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function' ? window.chrome.webview.postMessage.bind(window.chrome.webview) : null);
      if (poster) {
        poster(JSON.stringify({
          token: __OMNI_TOKEN__,
          type: 'omnisns:account-identity',
          service: platform,
          handle: handle,
          following: typeof following === 'number' ? following : null,
          followers: typeof followers === 'number' ? followers : null
        }));
      }
    } catch (_) {}
  }

  function fetchBlueskySelfDid(handle) {
    if (platform !== 'bluesky' || selfDid || selfDidFetchStarted || !handle) return;
    if (/^did:/i.test(handle)) {
      selfDid = handle;
      return;
    }
    selfDidFetchStarted = true;
    internalFetch('https://public.api.bsky.app/xrpc/app.bsky.actor.getProfile?actor=' + encodeURIComponent(handle), {
      method: 'GET'
    }).then(function(res) {
      if (!res || !res.ok) return;
      return res.json().then(function(p) {
        if (p && typeof p.did === 'string' && p.did) {
          selfDid = p.did;
          bindUserId(handle, p.did);
        }
        if (p && p.handle) {
          recordStats(p.handle, p.followersCount, p.followsCount, null, null, null, null);
        }
        scheduleRelBatch();
      }).catch(function() {});
    }).catch(function() {});
  }

  function setSelfHandle(raw) {
    var h = normalizeHandle(raw);
    if (!h) return;
    var changed = h !== selfHandle;
    selfHandle = h;
    var cached = statsMap[h];
    postIdentityToHost(h, cached ? cached.following : null, cached ? cached.followers : null);
    if (platform === 'bluesky' && !selfDid) {
      if (userIdMap[h] && /^did:/i.test(userIdMap[h])) {
        selfDid = userIdMap[h];
      } else {
        fetchBlueskySelfDid(h);
      }
    }
    if (changed && (!cached || (cached.following === null && cached.followers === null))) {
      enqueueFetch(h, true, false);
    }
  }

  function hasUsableStats(entry) {
    return !!(entry && (typeof entry.followers === 'number' || typeof entry.following === 'number'));
  }

  function computeRelation(entry, handle) {
    if (!handle || handle === selfHandle) return '';
    var iFollow = entry && typeof entry.iFollow === 'boolean' ? entry.iFollow : (selfFollowingSet[handle] ? true : null);
    var followsMe = entry && typeof entry.followsMe === 'boolean' ? entry.followsMe : (selfFollowersSet[handle] ? true : null);
    if (iFollow === true && followsMe === true) return 'mutual';
    if (iFollow === true && followsMe === false) return 'oneway';
    if (iFollow === false && followsMe === true) return 'follower';
    if (iFollow === null && followsMe === true) return 'follower';
    return '';
  }

  function hasAnyDisplayData(entry, handle) {
    return hasUsableStats(entry) || !!computeRelation(entry, handle) || !!getFollowHistoryEntry(handle);
  }

  function recordStats(rawHandle, followers, following, posts, isPrivate, iFollow, followsMe, outgoingRequest) {
    var h = normalizeHandle(rawHandle);
    if (!h) return false;
    var f1 = typeof followers === 'number' && isFinite(followers) && followers >= 0 ? Math.round(followers) : null;
    var f2 = typeof following === 'number' && isFinite(following) && following >= 0 ? Math.round(following) : null;
    var p = typeof posts === 'number' && isFinite(posts) && posts >= 0 ? Math.round(posts) : null;
    var priv = typeof isPrivate === 'boolean' ? isPrivate : (typeof privateMap[h] === 'boolean' ? privateMap[h] : null);
    var relOut = typeof iFollow === 'boolean' ? iFollow : null;
    var relIn = typeof followsMe === 'boolean' ? followsMe : null;
    var relReq = typeof outgoingRequest === 'boolean' ? outgoingRequest : null;
    if (typeof isPrivate === 'boolean') privateMap[h] = isPrivate;
    if (relIn === true) rememberSelfFollower(h);
    if (relOut !== null) rememberSelfFollowing(h, relOut);

    var reqChanged = false;
    if (relReq === true) {
      if (!outgoingRequestMap[h]) {
        outgoingRequestMap[h] = true;
        reqChanged = true;
      }
      rememberFollowHistory(h, 'r', false, Date.now());
    } else if (relReq === false && outgoingRequestMap[h]) {
      delete outgoingRequestMap[h];
      reqChanged = true;
    }

    if (f1 === null && f2 === null && relOut === null && relIn === null && !reqChanged) return false;

    if (f1 !== null || f2 !== null) delete failedMap[h];
    var prev = statsMap[h];
    var nextFollowers = f1 !== null ? f1 : (prev ? prev.followers : null);
    var nextFollowing = f2 !== null ? f2 : (prev ? prev.following : null);
    var nextPosts = p !== null ? p : (prev ? prev.posts : null);
    var nextPriv = priv !== null ? priv : (prev ? prev.isPrivate : null);
    var nextIFollow = relOut !== null ? relOut : (prev ? prev.iFollow : null);
    var nextFollowsMe = relIn !== null ? relIn : (prev ? prev.followsMe : null);

    if (nextIFollow === true) {
      if (outgoingRequestMap[h]) {
        delete outgoingRequestMap[h];
        reqChanged = true;
      }
      rememberFollowHistory(h, 'f', false, followedAtMap[h] || Date.now());
    }

    if (prev && prev.iFollow === false && nextIFollow === true && !followedAtMap[h]) {
      rememberFollowedAt(h, Date.now());
    } else if (nextIFollow === false && !outgoingRequestMap[h] && followedAtMap[h]) {
      // 鍵垢のリクエスト承認待ち (outgoingRequestMap[h]) 中は followedAtMap を消さず、
      // かつ一度フォロー試行した履歴 (selfFollowHistoryMap) は解除・不承認後も保持する。
      forgetFollowedAt(h);
    }
    var changed = !prev ||
      reqChanged ||
      prev.followers !== nextFollowers ||
      prev.following !== nextFollowing ||
      prev.posts !== nextPosts ||
      prev.isPrivate !== nextPriv ||
      prev.iFollow !== nextIFollow ||
      prev.followsMe !== nextFollowsMe;
    statsMap[h] = {
      followers: nextFollowers,
      following: nextFollowing,
      posts: nextPosts,
      isPrivate: nextPriv,
      iFollow: nextIFollow,
      followsMe: nextFollowsMe,
      ts: Date.now()
    };
    if (changed) {
      schedulePersistCache();
      scheduleRenderBadges();
    }
    if (h === selfHandle) {
      postIdentityToHost(h, nextFollowing, nextFollowers);
    }
    return true;
  }

  function recordRelation(rawHandle, iFollow, followsMe, outgoingRequest) {
    return recordStats(rawHandle, null, null, null, null, iFollow, followsMe, outgoingRequest);
  }

  window.__omniBindBlueskyFollowUri = function(handleOrDid, uri) {
    try { bindBlueskyFollowUri(handleOrDid, uri); } catch (_) {}
  };

  window.__omniCanonicalTargetKey = function(rawKey, fallbackHandle) {
    try {
      var k = String(rawKey || '').trim().toLowerCase();
      if (k) {
        if (followRkeyMap[k]) k = followRkeyMap[k];
        if (idToHandleMap[k]) return idToHandleMap[k];
        var nh = normalizeHandle(k);
        if (nh) return idToHandleMap[nh] || nh;
        return k;
      }
      var fb = normalizeHandle(fallbackHandle || '');
      if (fb) return idToHandleMap[fb] || fb;
    } catch (_) {}
    return '';
  };

  function isFollowListContextActive() {
    try {
      var p = (window.location && window.location.pathname) || '';
      if (/\/(?:followers|following|follows|known-followers|liked-by|reposted-by|mutuals|friends)(?:\/|$)/i.test(p)) {
        return true;
      }
      var dlgs = document.querySelectorAll('[role="dialog"]');
      for (var i = 0; i < dlgs.length; i++) {
        var r = dlgs[i].getBoundingClientRect();
        if (r.width > 140 && r.height > 140 && dlgs[i].querySelector('[data-omni-ff-row], a[href]')) {
          return true;
        }
      }
    } catch (_) {}
    return false;
  }

  // フォロー／アンフォロー操作を即座に記憶・バッジへ反映するフック
  window.__omniOnFollowAction = function(action, targetKey, fallbackHandle) {
    try {
      var isFollow = action === 'follow';
      var key = String(targetKey || '').trim().toLowerCase();
      var h = '';
      if (key) {
        if (followRkeyMap[key]) key = followRkeyMap[key];
        if (idToHandleMap[key]) h = idToHandleMap[key];
        else if (!/^\d+$/.test(key)) h = normalizeHandle(key);
      }
      if (!h && fallbackHandle) {
        h = normalizeHandle(fallbackHandle);
        if (h && key && /^\d+$/.test(key)) {
          idToHandleMap[key] = h;
          userIdMap[h] = key;
        }
      }
      // フォロワー一覧モーダル／一覧ページ上で対象が未解決のときにプロフィール主へ誤帰属しない
      if (!h && !isFollowListContextActive()) {
        h = getCurrentProfileHandleFromUrl();
      }
      if (h && h !== selfHandle) {
        if (isFollow) {
          var nowMs = Date.now();
          var prevTs = followedAtMap[h];
          if (!prevTs || nowMs - prevTs > 5000) {
            rememberFollowedAt(h, nowMs);
          }
          var initialStatus = privateMap[h] === true ? 'r' : 'f';
          if (initialStatus === 'r') outgoingRequestMap[h] = true;
          rememberFollowHistory(h, initialStatus, true, nowMs);
        } else {
          delete outgoingRequestMap[h];
          forgetFollowedAt(h);
        }
        recordRelation(h, isFollow, null, isFollow ? (privateMap[h] === true ? true : null) : false);
        var mappedDid = userIdMap[h];
        if (mappedDid && /^did:/i.test(mappedDid)) {
          recordRelation(mappedDid.toLowerCase(), isFollow, null, null);
        }
        if (isFollow) {
          enqueueFetch(h, true, false);
          scheduleRelBatch(120);
        }
        scheduleRenderBadges(60);
      }
    } catch (_) {}
  };

  // ブロック時に「現在フォロー中のユーザーか」を判定するフック（フォロー中のみ解除カウントに含める）
  window.__omniIsFollowingUser = function(targetKey, fallbackHandle) {
    try {
      var key = String(targetKey || '').trim().toLowerCase();
      var h = '';
      if (key) {
        if (followRkeyMap[key]) key = followRkeyMap[key];
        if (idToHandleMap[key]) h = idToHandleMap[key];
        else if (!/^\d+$/.test(key)) h = normalizeHandle(key);
      }
      if (!h && fallbackHandle) {
        h = normalizeHandle(fallbackHandle);
        if (h && key && /^\d+$/.test(key)) {
          idToHandleMap[key] = h;
          userIdMap[h] = key;
        }
      }
      if (!h) h = getCurrentProfileHandleFromUrl();
      if (!h || h === selfHandle) return null;
      var ent = getStatsEntry(h);
      if (ent && typeof ent.iFollow === 'boolean') return ent.iFollow;
      if (selfFollowingSet[h]) return true;
      if (followedAtMap[h]) return true;
    } catch (_) {}
    return null;
  };

  function extractRelationFromObject(obj) {
    var iFollow = null;
    var followsMe = null;
    var outgoingRequest = null;
    if (!obj || typeof obj !== 'object') return { iFollow: null, followsMe: null, outgoingRequest: null };

    // Instagram / Threads friendship_status
    var fs = obj.friendship_status || obj.friendshipStatus || obj.relationship;
    if (fs && typeof fs === 'object') {
      if (typeof fs.following === 'boolean') iFollow = fs.following;
      else if (typeof fs.is_following === 'boolean') iFollow = fs.is_following;
      else if (typeof fs.isFollowing === 'boolean') iFollow = fs.isFollowing;

      if (typeof fs.followed_by === 'boolean') followsMe = fs.followed_by;
      else if (typeof fs.followedBy === 'boolean') followsMe = fs.followedBy;
      else if (typeof fs.is_followed_by === 'boolean') followsMe = fs.is_followed_by;
      else if (typeof fs.isFollowedBy === 'boolean') followsMe = fs.isFollowedBy;
      else if (typeof fs.is_followed === 'boolean') followsMe = fs.is_followed;
      else if (typeof fs.isFollowed === 'boolean') followsMe = fs.isFollowed;

      if (typeof fs.outgoing_request === 'boolean') outgoingRequest = fs.outgoing_request;
      else if (typeof fs.outgoingRequest === 'boolean') outgoingRequest = fs.outgoingRequest;
      else if (typeof fs.requested === 'boolean') outgoingRequest = fs.requested;
      else if (typeof fs.is_requested === 'boolean') outgoingRequest = fs.is_requested;
    }

    // Bluesky viewer object
    if (obj.viewer && typeof obj.viewer === 'object') {
      if ('following' in obj.viewer) iFollow = !!obj.viewer.following;
      if ('followedBy' in obj.viewer) followsMe = !!obj.viewer.followedBy;
      if (typeof obj.viewer.isFollowing === 'boolean') iFollow = obj.viewer.isFollowing;
      if (typeof obj.viewer.isFollowedBy === 'boolean') followsMe = obj.viewer.isFollowedBy;
    }

    // Direct flags across Instagram / Threads / Misskey / Mastodon / mixi2 / Weibo / pixiv / X / Generic
    if (iFollow === null) {
      if (typeof obj.followed_by_viewer === 'boolean') iFollow = obj.followed_by_viewer;
      else if (typeof obj.followedByViewer === 'boolean') iFollow = obj.followedByViewer;
      else if (typeof obj.is_following === 'boolean') iFollow = obj.is_following;
      else if (typeof obj.isFollowing === 'boolean') iFollow = obj.isFollowing;
      else if (typeof obj.following === 'boolean') iFollow = obj.following;
      else if (typeof obj.viewer_is_following === 'boolean') iFollow = obj.viewer_is_following;
      else if (typeof obj.text_post_app_is_following === 'boolean') iFollow = obj.text_post_app_is_following;
      else if (typeof obj.is_followed_by_viewer === 'boolean') iFollow = obj.is_followed_by_viewer;
    }
    if (followsMe === null) {
      if (typeof obj.follows_viewer === 'boolean') followsMe = obj.follows_viewer;
      else if (typeof obj.followsViewer === 'boolean') followsMe = obj.followsViewer;
      else if (typeof obj.followed_by === 'boolean') followsMe = obj.followed_by;
      else if (typeof obj.followedBy === 'boolean') followsMe = obj.followedBy;
      else if (typeof obj.is_followed === 'boolean') followsMe = obj.is_followed;
      else if (typeof obj.isFollowed === 'boolean') followsMe = obj.isFollowed;
      else if (typeof obj.is_followed_by === 'boolean') followsMe = obj.is_followed_by;
      else if (typeof obj.isFollowedBy === 'boolean') followsMe = obj.isFollowedBy;
      else if (typeof obj.follow_me === 'boolean') followsMe = obj.follow_me;
      else if (typeof obj.follows_me === 'boolean') followsMe = obj.follows_me;
      else if (typeof obj.followsMe === 'boolean') followsMe = obj.followsMe;
      else if (typeof obj.is_following_viewer === 'boolean') followsMe = obj.is_following_viewer;
    }
    if (outgoingRequest === null) {
      if (typeof obj.outgoing_request === 'boolean') outgoingRequest = obj.outgoing_request;
      else if (typeof obj.outgoingRequest === 'boolean') outgoingRequest = obj.outgoingRequest;
      else if (typeof obj.requested_by_viewer === 'boolean') outgoingRequest = obj.requested_by_viewer;
      else if (typeof obj.requestedByViewer === 'boolean') outgoingRequest = obj.requestedByViewer;
      else if (typeof obj.requested === 'boolean') outgoingRequest = obj.requested;
      else if (typeof obj.hasPendingFollowRequestFromYou === 'boolean') outgoingRequest = obj.hasPendingFollowRequestFromYou;
      else if (typeof obj.has_pending_follow_request_from_you === 'boolean') outgoingRequest = obj.has_pending_follow_request_from_you;
      else if (typeof obj.hasPendingFollowRequest === 'boolean') outgoingRequest = obj.hasPendingFollowRequest;
      else if (typeof obj.follow_request_sent === 'boolean') outgoingRequest = obj.follow_request_sent;
      else if (typeof obj.followRequestSent === 'boolean') outgoingRequest = obj.followRequestSent;
    }

    // TikTok numeric relation / followStatus / followerStatus
    if (typeof obj.relation === 'number') {
      if (obj.relation === 2) { iFollow = true; followsMe = true; }
      else if (obj.relation === 1) { iFollow = true; followsMe = false; }
      else if (obj.relation === 3) { iFollow = false; followsMe = true; }
      else if (obj.relation === 0) { iFollow = false; followsMe = false; }
    }
    if (typeof obj.followStatus === 'number') {
      if (obj.followStatus === 2) { iFollow = true; followsMe = true; }
      else if (obj.followStatus === 1) { iFollow = true; }
      else if (obj.followStatus === 0 && iFollow === null) { iFollow = false; }
    }
    if (typeof obj.followerStatus === 'number') {
      if (obj.followerStatus === 1) followsMe = true;
      else if (obj.followerStatus === 0 && followsMe === null) followsMe = false;
    }

    // Explicit mutual / friend indicators (Facebook / VK / Generic)
    if (obj.is_mutual === true || obj.isMutual === true || obj.mutual_follow === true ||
        obj.is_viewer_friend === true || obj.are_friends === true ||
        obj.friendship_status === 'ARE_FRIENDS' || obj.friend_status === 3) {
      iFollow = true;
      followsMe = true;
    } else if (obj.friend_status === 1 && iFollow === null) {
      iFollow = true;
      followsMe = false;
    } else if (obj.friend_status === 2 && followsMe === null) {
      iFollow = false;
      followsMe = true;
    }

    return { iFollow: iFollow, followsMe: followsMe, outgoingRequest: outgoingRequest };
  }

  function extractFromJsonObject(root) {
    if (!root || typeof root !== 'object') return false;
    var foundStats = false;
    var stack = [{ node: root, depth: 0 }];
    var visited = 0;
    while (stack.length > 0 && visited < 1600) {
      var cur = stack.pop();
      var obj = cur.node;
      var depth = cur.depth;
      if (!obj || typeof obj !== 'object' || depth > 12) continue;
      visited++;
      if (Array.isArray(obj)) {
        for (var i = obj.length - 1; i >= 0; i--) {
          if (obj[i] && typeof obj[i] === 'object') {
            stack.push({ node: obj[i], depth: depth + 1 });
          }
        }
        continue;
      }

      // Instagram friendships/show_many map: { friendship_statuses: { "<pk>": { following, followed_by, outgoing_request } } }
      if (obj.friendship_statuses && typeof obj.friendship_statuses === 'object' && !Array.isArray(obj.friendship_statuses)) {
        var fMap = obj.friendship_statuses;
        var fKeys = Object.keys(fMap);
        for (var fi = 0; fi < fKeys.length && fi < 200; fi++) {
          var pk = fKeys[fi];
          var stObj = fMap[pk];
          var mappedHandle = idToHandleMap[pk];
          if (mappedHandle && stObj && typeof stObj === 'object') {
            var rMany = extractRelationFromObject(stObj);
            if (rMany.iFollow !== null || rMany.followsMe !== null || rMany.outgoingRequest !== null) {
              if (recordRelation(mappedHandle, rMany.iFollow, rMany.followsMe, rMany.outgoingRequest)) foundStats = true;
            }
          }
        }
      }

      // Bluesky app.bsky.graph.getRelationships response item: { did, following, followedBy }
      if (typeof obj.did === 'string' && obj.did.indexOf('did:') === 0 &&
          ('following' in obj || 'followedBy' in obj) && !obj.handle) {
        var didKey = obj.did.toLowerCase();
        var bskyHandle = idToHandleMap[obj.did] || idToHandleMap[didKey];
        var bOut = typeof obj.following === 'string' ? true : (obj.following === undefined ? false : !!obj.following);
        var bIn = typeof obj.followedBy === 'string' ? true : (obj.followedBy === undefined ? false : !!obj.followedBy);
        if (typeof obj.following === 'string') bindBlueskyFollowUri(bskyHandle || didKey, obj.following);
        if (bskyHandle) {
          if (recordRelation(bskyHandle, bOut, bIn, null)) foundStats = true;
        }
        if (recordRelation(didKey, bOut, bIn, null)) foundStats = true;
      }

      // Mastodon /api/v1/accounts/relationships item: { id, following: bool, followed_by: bool, requested: bool }
      if (typeof obj.id === 'string' && typeof obj.following === 'boolean' && typeof obj.followed_by === 'boolean' && !obj.username) {
        var mHandle = idToHandleMap[obj.id] || idToHandleMap[obj.id.toLowerCase()];
        if (mHandle) {
          var mReq = typeof obj.requested === 'boolean' ? obj.requested : null;
          if (recordRelation(mHandle, obj.following, obj.followed_by, mReq)) foundStats = true;
        }
      }

      var candidateHandle =
        (typeof obj.username === 'string' && obj.username) ||
        (typeof obj.handle === 'string' && obj.handle) ||
        (typeof obj.uniqueId === 'string' && obj.uniqueId) ||
        (typeof obj.acct === 'string' && obj.acct) ||
        (typeof obj.screen_name === 'string' && obj.screen_name) ||
        (typeof obj.screenName === 'string' && obj.screenName) ||
        (typeof obj.userName === 'string' && obj.userName) ||
        (platform === 'pixiv' && typeof obj.userId === 'string' && obj.userId) ||
        (platform === 'bluesky' && typeof obj.did === 'string' && obj.did.indexOf('did:') === 0 && obj.did) ||
        '';
      if (candidateHandle) {
        var normH = normalizeHandle(candidateHandle);
        var bskyDidNorm = (platform === 'bluesky' && typeof obj.did === 'string' && obj.did.indexOf('did:') === 0)
          ? obj.did.trim().toLowerCase()
          : '';
        if (!normH && bskyDidNorm) normH = bskyDidNorm;
        if (normH) {
          var rawId = obj.pk || obj.pk_id || obj.did || obj.id || obj.fbid_v2 || obj.userId;
          bindUserId(normH, rawId);
          if (platform === 'bluesky' && obj.viewer && typeof obj.viewer === 'object' && typeof obj.viewer.following === 'string') {
            bindBlueskyFollowUri(normH, obj.viewer.following);
          }
          var privFlag = typeof obj.is_private === 'boolean' ? obj.is_private
            : (typeof obj.locked === 'boolean' ? obj.locked
            : (typeof obj.isLocked === 'boolean' ? obj.isLocked
            : (typeof obj.privateAccount === 'boolean' ? obj.privateAccount : null)));
          if (typeof privFlag === 'boolean') {
            privateMap[normH] = privFlag;
          }

          var statsSrc = (obj.stats && typeof obj.stats === 'object') ? obj.stats
            : ((obj.authorStats && typeof obj.authorStats === 'object') ? obj.authorStats : null);

          var flwrs = null;
          var flwng = null;
          var posts = null;

          if (typeof obj.follower_count === 'number') flwrs = obj.follower_count;
          else if (typeof obj.followers_count === 'number') flwrs = obj.followers_count;
          else if (typeof obj.text_post_app_follower_count === 'number') flwrs = obj.text_post_app_follower_count;
          else if (typeof obj.followersCount === 'number') flwrs = obj.followersCount;
          else if (typeof obj.followerCount === 'number') flwrs = obj.followerCount;
          else if (obj.edge_followed_by && typeof obj.edge_followed_by.count === 'number') flwrs = obj.edge_followed_by.count;
          else if (statsSrc && typeof statsSrc.followerCount === 'number') flwrs = statsSrc.followerCount;

          if (typeof obj.following_count === 'number') flwng = obj.following_count;
          else if (typeof obj.follows_count === 'number') flwng = obj.follows_count;
          else if (typeof obj.followingCount === 'number') flwng = obj.followingCount;
          else if (typeof obj.followsCount === 'number') flwng = obj.followsCount;
          else if (typeof obj.following === 'number') flwng = obj.following;
          else if (obj.edge_follow && typeof obj.edge_follow.count === 'number') flwng = obj.edge_follow.count;
          else if (statsSrc && typeof statsSrc.followingCount === 'number') flwng = statsSrc.followingCount;

          var rel = extractRelationFromObject(obj);
          if (flwrs !== null || flwng !== null || rel.iFollow !== null || rel.followsMe !== null || rel.outgoingRequest !== null) {
            if (recordStats(normH, flwrs, flwng, null, privFlag, rel.iFollow, rel.followsMe, rel.outgoingRequest)) {
              foundStats = true;
            }
            if (bskyDidNorm && bskyDidNorm !== normH) {
              recordStats(bskyDidNorm, flwrs, flwng, null, privFlag, rel.iFollow, rel.followsMe, rel.outgoingRequest);
            }
          }
        }
      }

      if (typeof obj.viewer_username === 'string' && obj.viewer_username) {
        setSelfHandle(obj.viewer_username);
      } else if (obj.viewer && typeof obj.viewer === 'object' && typeof obj.viewer.username === 'string') {
        setSelfHandle(obj.viewer.username);
      } else if (obj.logged_in_user && typeof obj.logged_in_user === 'object' && typeof obj.logged_in_user.username === 'string') {
        setSelfHandle(obj.logged_in_user.username);
      } else if (obj.PolarisViewer && typeof obj.PolarisViewer === 'object' && obj.PolarisViewer.data && typeof obj.PolarisViewer.data.username === 'string') {
        setSelfHandle(obj.PolarisViewer.data.username);
      }

      var keys = Object.keys(obj);
      for (var k = 0; k < keys.length; k++) {
        var v = obj[keys[k]];
        if (v && typeof v === 'object') {
          stack.push({ node: v, depth: depth + 1 });
        }
      }
    }
    return foundStats;
  }

  function extractFromHtmlForHandle(html, targetHandle) {
    if (!html || typeof html !== 'string') return false;
    var followers = null;
    var following = null;
    var posts = null;
    var isPrivate = null;
    var iFollow = null;
    var followsMe = null;
    var outgoingRequest = null;

    var m1 = /"edge_followed_by"\s*:\s*\{\s*"count"\s*:\s*(\d+)/.exec(html) ||
             /"follower_count"\s*:\s*(\d+)/.exec(html) ||
             /"followers_count"\s*:\s*(\d+)/.exec(html) ||
             /"followersCount"\s*:\s*(\d+)/.exec(html) ||
             /"followerCount"\s*:\s*(\d+)/.exec(html) ||
             /"text_post_app_follower_count"\s*:\s*(\d+)/.exec(html);
    if (m1) followers = parseInt(m1[1], 10);

    var m2 = /"edge_follow"\s*:\s*\{\s*"count"\s*:\s*(\d+)/.exec(html) ||
             /"following_count"\s*:\s*(\d+)/.exec(html) ||
             /"followingCount"\s*:\s*(\d+)/.exec(html) ||
             /"followsCount"\s*:\s*(\d+)/.exec(html);
    if (m2) following = parseInt(m2[1], 10);

    var mPriv = /"(?:is_private|privateAccount|locked)"\s*:\s*(true|false)/.exec(html);
    if (mPriv) isPrivate = mPriv[1] === 'true';

    var mOut = /"(?:followed_by_viewer|followedByViewer|is_following|isFollowing)"\s*:\s*(true|false)/.exec(html);
    if (mOut) iFollow = mOut[1] === 'true';
    var mIn = /"(?:follows_viewer|followsViewer|followed_by|followedBy|is_followed_by|isFollowedBy)"\s*:\s*(true|false)/.exec(html);
    if (mIn) followsMe = mIn[1] === 'true';
    var mReq = /"(?:outgoing_request|outgoingRequest|requested_by_viewer|requestedByViewer|hasPendingFollowRequestFromYou)"\s*:\s*(true|false)/.exec(html);
    if (mReq) outgoingRequest = mReq[1] === 'true';
    if (platform === 'tiktok') {
      var mRel = /"relation"\s*:\s*([0-3])/.exec(html);
      if (mRel) {
        var rv = parseInt(mRel[1], 10);
        if (rv === 2) { iFollow = true; followsMe = true; }
        else if (rv === 1) { iFollow = true; followsMe = false; }
        else if (rv === 3) { iFollow = false; followsMe = true; }
        else if (rv === 0) { iFollow = false; followsMe = false; }
      }
    }

    if (followers === null || following === null) {
      var metaMatch = /<meta[^>]+(?:name|property)=["'](?:og:description|description)["'][^>]+content=["']([^"']+)["']/i.exec(html) ||
                      /<meta[^>]+content=["']([^"']+)["'][^>]+(?:name|property)=["'](?:og:description|description)["']/i.exec(html);
      if (metaMatch && metaMatch[1]) {
        var desc = metaMatch[1];
        if (followers === null) {
          var mf = /([0-9.,]+[KMB]?)\s+Followers/i.exec(desc) || /フォロワー\s*([0-9.,]+[万千億KMB]?)\s*人?/.exec(desc);
          if (mf) followers = parseHumanNumber(mf[1]);
        }
        if (following === null) {
          var mg = /([0-9.,]+[KMB]?)\s+Following/i.exec(desc) || /フォロー中\s*([0-9.,]+[万千億KMB]?)\s*人?/.exec(desc);
          if (mg) following = parseHumanNumber(mg[1]);
        }
      }
    }

    if (followers !== null || following !== null || iFollow !== null || followsMe !== null || outgoingRequest !== null) {
      return recordStats(targetHandle, followers, following, null, isPrivate, iFollow, followsMe, outgoingRequest);
    }
    return false;
  }

  function captureHeaderPair(key, val) {
    if (!key || !val) return;
    var k = String(key).toLowerCase().trim();
    if (k === 'x-ig-app-id' || k === 'x-csrftoken' || k === 'x-ig-www-claim' ||
        k === 'x-asbd-id' || k === 'x-fb-lsd' || k === 'x-bloks-version-id' ||
        k === 'authorization') {
      capturedHeaders[k] = String(val).trim();
    }
  }

  function captureRequestHeaders(headers) {
    if (!headers) return;
    try {
      if (typeof Headers !== 'undefined' && headers instanceof Headers) {
        headers.forEach(function(v, k) { captureHeaderPair(k, v); });
      } else if (Array.isArray(headers)) {
        for (var i = 0; i < headers.length; i++) {
          if (headers[i] && headers[i].length >= 2) captureHeaderPair(headers[i][0], headers[i][1]);
        }
      } else if (typeof headers === 'object') {
        var ks = Object.keys(headers);
        for (var j = 0; j < ks.length; j++) captureHeaderPair(ks[j], headers[ks[j]]);
      }
    } catch (_) {}
  }

  function captureRequestMeta(url, body) {
    var u = String(url || '');
    if (platform === 'generic') {
      if (u.indexOf('/api/v1/accounts') >= 0 || u.indexOf('/api/v1/timelines') >= 0) {
        platform = 'mastodon';
      } else if (u.indexOf('/api/notes/') >= 0 || u.indexOf('/api/users/') >= 0) {
        platform = 'misskey';
      }
    }
    if (platform === 'misskey' && body && typeof body === 'string' && body.indexOf('"i"') >= 0 && body.length < 8192) {
      try {
        var parsed = JSON.parse(body);
        if (parsed && typeof parsed.i === 'string' && parsed.i.length >= 8) {
          capturedMisskeyToken = parsed.i;
        }
      } catch (_) {}
    }
    captureProfileGraphqlTemplate(url, body);
  }

  function captureProfileGraphqlTemplate(url, body) {
    if (platform !== 'instagram' && platform !== 'threads') return;
    if (!url || !body) return;
    var u = String(url);
    if (u.indexOf('/graphql') < 0) return;
    try {
      var str = '';
      if (typeof body === 'string') str = body;
      else if (typeof URLSearchParams !== 'undefined' && body instanceof URLSearchParams) str = body.toString();
      if (!str || str.indexOf('doc_id=') < 0) return;
      var params = new URLSearchParams(str);
      var fname = params.get('fb_api_req_friendly_name') || '';
      if (!/PolarisProfilePageContentQuery|PolarisProfileHoverCardQuery|BarcelonaProfileRootQuery|BarcelonaProfilePageQuery/i.test(fname)) {
        return;
      }
      var docId = params.get('doc_id') || '';
      var varsStr = params.get('variables') || '';
      if (!docId || !varsStr) return;
      var varsObj = JSON.parse(varsStr);
      if (!varsObj || typeof varsObj !== 'object') return;
      var idKey = '';
      if (typeof varsObj.id === 'string' || typeof varsObj.id === 'number') idKey = 'id';
      else if (typeof varsObj.userID === 'string' || typeof varsObj.userID === 'number') idKey = 'userID';
      else if (typeof varsObj.user_id === 'string' || typeof varsObj.user_id === 'number') idKey = 'user_id';
      if (!idKey) return;
      var baseParams = Object.create(null);
      params.forEach(function(v, k) {
        if (k !== 'variables') baseParams[k] = v;
      });
      capturedProfileGql = {
        url: u,
        fname: fname,
        idKey: idKey,
        templateVars: varsObj,
        baseParams: baseParams
      };
    } catch (_) {}
  }

  function shouldSniffUrl(rawUrl) {
    var u = String(rawUrl || '').toLowerCase();
    if (!u || /\.(?:png|jpe?g|gif|webp|svg|ico|woff2?|ttf|mp4|webm|m3u8|ts|css)(?:\?|$)/i.test(u)) return false;
    if (platform === 'instagram' || platform === 'threads') {
      if (u.indexOf('logging') >= 0 || u.indexOf('/ajax/bz') >= 0 || u.indexOf('/qp/') >= 0 ||
          u.indexOf('telemetry') >= 0 || u.indexOf('metrics') >= 0 || u.indexOf('heartbeat') >= 0 ||
          u.indexOf('presence') >= 0 || u.indexOf('push/') >= 0 || u.indexOf('direct_v2/threads') >= 0) {
        return false;
      }
      return u.indexOf('/graphql') >= 0 || u.indexOf('/api/v1/') >= 0;
    }
    if (platform === 'bluesky') {
      return u.indexOf('/xrpc/app.bsky.') >= 0 ||
             u.indexOf('/xrpc/com.atproto.server.getsession') >= 0 ||
             u.indexOf('/xrpc/com.atproto.server.refreshsession') >= 0;
    }
    if (platform === 'mastodon') {
      return u.indexOf('/api/v1/') >= 0 || u.indexOf('/api/v2/') >= 0;
    }
    if (platform === 'misskey') {
      return u.indexOf('/api/') >= 0;
    }
    if (platform === 'pixiv') {
      return u.indexOf('/ajax/') >= 0;
    }
    return u.indexOf('/api') >= 0 || u.indexOf('graphql') >= 0 || u.indexOf('/ajax') >= 0 ||
           u.indexOf('user') >= 0 || u.indexOf('follow') >= 0 || u.indexOf('profile') >= 0 ||
           u.indexOf('friend') >= 0 || u.indexOf('relation') >= 0;
  }

  function sniffJsonText(txt, reqUrl) {
    if (!txt || txt.length > 1800000) return;
    var uLower = String(reqUrl || '').toLowerCase();
    var isBskySession = platform === 'bluesky' &&
      (uLower.indexOf('com.atproto.server.getsession') >= 0 || uLower.indexOf('com.atproto.server.refreshsession') >= 0);
    if (!isBskySession &&
        txt.indexOf('follower') < 0 && txt.indexOf('edge_followed_by') < 0 &&
        txt.indexOf('followersCount') < 0 && txt.indexOf('followsCount') < 0 &&
        txt.indexOf('followed_by') < 0 && txt.indexOf('followedBy') < 0 &&
        txt.indexOf('friendship_status') < 0 && txt.indexOf('follows_viewer') < 0 &&
        txt.indexOf('isFollowed') < 0 && txt.indexOf('is_followed') < 0 &&
        txt.indexOf('viewer_username') < 0 && txt.indexOf('"username"') < 0 &&
        txt.indexOf('"uniqueId"') < 0 && txt.indexOf('"acct"') < 0 &&
        !(platform === 'bluesky' && txt.indexOf('"handle"') >= 0)) {
      return;
    }
    if (/(?:getfollowers|getfollows|getknownfollowers|searchactors|getlikes|getrepostedby|friendships|followers|following|user\/list)/i.test(uLower)) {
      afApiBatchSeq++;
    }
    try {
      var clean = txt.indexOf('for (;;);') === 0 ? txt.slice(9) : txt;
      var parsed = JSON.parse(clean);
      if (isBskySession && parsed && typeof parsed === 'object') {
        if (typeof parsed.did === 'string' && parsed.did.indexOf('did:') === 0) {
          selfDid = parsed.did;
        }
        if (typeof parsed.handle === 'string' && parsed.handle) {
          var sh = normalizeHandle(parsed.handle);
          if (sh && selfDid) bindUserId(sh, selfDid);
          setSelfHandle(parsed.handle);
        }
      }
      var found = extractFromJsonObject(parsed);
      if (platform === 'instagram' || platform === 'bluesky' || platform === 'mastodon') {
        scheduleRelBatch(140);
      }
      if (platform === 'bluesky' && (found || isAccountFilterActive())) {
        scheduleRenderBadges(50);
      }
    } catch (_) {
      try {
        var lines = txt.split('\n');
        for (var i = 0; i < lines.length && i < 30; i++) {
          var line = lines[i].trim();
          if (line.length > 2 && line[0] === '{') {
            extractFromJsonObject(JSON.parse(line));
          }
        }
      } catch (_) {}
    }
  }

  var origFetchRef = window.fetch;
  try {
    if (typeof origFetchRef === 'function') {
      window.fetch = function(input, init) {
        var isInternal = !!(init && init.__omniStatsInternal);
        if (isInternal) {
          return origFetchRef.apply(this, arguments);
        }
        var reqUrl = extractFetchUrl(input);
        try {
          if (init && init.headers) captureRequestHeaders(init.headers);
          if (input && typeof input === 'object' && input.headers) captureRequestHeaders(input.headers);
          captureRequestMeta(reqUrl, init && init.body ? init.body : null);
        } catch (_) {}
        var promise = origFetchRef.apply(this, arguments);
        if (shouldSniffUrl(reqUrl) && promise && typeof promise.then === 'function') {
          promise.then(function(res) {
            try {
              if (!res || !res.ok || typeof res.clone !== 'function') return;
              var ct = (res.headers && res.headers.get && res.headers.get('content-type')) || '';
              if (ct.indexOf('json') >= 0 || ct.indexOf('text/plain') >= 0 || ct.indexOf('javascript') >= 0) {
                res.clone().text().then(function(txt) { sniffJsonText(txt, reqUrl); }, function() {});
              }
            } catch (_) {}
          }, function() {});
        }
        return promise;
      };
    }
  } catch (_) {}

  try {
    var origOpen = XMLHttpRequest.prototype.open;
    var origSetHeader = XMLHttpRequest.prototype.setRequestHeader;
    var origSend = XMLHttpRequest.prototype.send;
    if (typeof origOpen === 'function' && typeof origSend === 'function') {
      XMLHttpRequest.prototype.open = function(method, url) {
        try { this.__omniStatsUrl = extractFetchUrl(url); } catch (_) {}
        return origOpen.apply(this, arguments);
      };
      if (typeof origSetHeader === 'function') {
        XMLHttpRequest.prototype.setRequestHeader = function(name, value) {
          try { captureHeaderPair(name, value); } catch (_) {}
          return origSetHeader.apply(this, arguments);
        };
      }
      XMLHttpRequest.prototype.send = function(body) {
        try {
          var xhrUrl = this.__omniStatsUrl;
          captureRequestMeta(xhrUrl, body);
          if (shouldSniffUrl(xhrUrl)) {
            this.addEventListener('load', function() {
              try {
                if (this.status >= 200 && this.status < 300 &&
                    (!this.responseType || this.responseType === 'text') &&
                    typeof this.responseText === 'string') {
                  sniffJsonText(this.responseText, xhrUrl);
                }
              } catch (_) {}
            }, { once: true });
          }
        } catch (_) {}
        return origSend.apply(this, arguments);
      };
    }
  } catch (_) {}

  function internalFetch(url, opts) {
    var o = Object.assign({ __omniStatsInternal: true }, opts || {});
    return origFetchRef ? origFetchRef.call(window, url, o) : window.fetch(url, o);
  }

  function buildIgHeaders(appIdOverride) {
    var h = {
      'x-ig-app-id': appIdOverride || capturedHeaders['x-ig-app-id'] || '936619743392459',
      'x-requested-with': 'XMLHttpRequest',
      'accept': '*/*'
    };
    var csrf = getCookieValue('csrftoken') || capturedHeaders['x-csrftoken'];
    if (csrf) h['x-csrftoken'] = csrf;
    var claim = capturedHeaders['x-ig-www-claim'] || '';
    if (!claim) {
      try { claim = (window.sessionStorage && window.sessionStorage.getItem('www-claim-v2')) || ''; } catch (_) {}
    }
    if (claim) h['x-ig-www-claim'] = claim;
    if (capturedHeaders['x-asbd-id']) h['x-asbd-id'] = capturedHeaders['x-asbd-id'];
    if (capturedHeaders['x-fb-lsd']) h['x-fb-lsd'] = capturedHeaders['x-fb-lsd'];
    if (capturedHeaders['x-bloks-version-id']) h['x-bloks-version-id'] = capturedHeaders['x-bloks-version-id'];
    return h;
  }

  function tryFetchSelfByCookie() {
    if (platform !== 'instagram' || selfHandle) return;
    var now = Date.now();
    if (now - selfIdFetchLastAt < 25000) return;
    var dsUserId = getCookieValue('ds_user_id');
    if (!dsUserId || !/^\d{5,24}$/.test(dsUserId)) return;
    selfIdFetchLastAt = now;
    var headers = buildIgHeaders();
    internalFetch('/api/v1/users/' + encodeURIComponent(dsUserId) + '/info/', {
      method: 'GET',
      credentials: 'include',
      headers: headers
    }).then(function(res) {
      if (!res || !res.ok) return null;
      return res.json().catch(function() { return null; });
    }).then(function(data) {
      var u = data && data.user;
      if (u && typeof u.username === 'string' && u.username) {
        setSelfHandle(u.username);
        extractFromJsonObject(data);
        return;
      }
      if (selfHandle) return;
      return internalFetch('/api/v1/accounts/current_user/?edit=true', {
        method: 'GET',
        credentials: 'include',
        headers: headers
      }).then(function(r2) {
        if (!r2 || !r2.ok) return null;
        return r2.json().catch(function() { return null; });
      }).then(function(d2) {
        var u2 = d2 && d2.user;
        if (u2 && typeof u2.username === 'string' && u2.username) {
          setSelfHandle(u2.username);
        }
      });
    }).catch(function() {});
  }

  function scanSsrScripts() {
    try {
      var scripts = document.querySelectorAll('script[type="application/json"]:not([data-omni-ff-ssr]), script#__UNIVERSAL_DATA_FOR_REHYDRATION__:not([data-omni-ff-ssr]), script#SIGI_STATE:not([data-omni-ff-ssr])');
      if (!scripts || scripts.length === 0) return;
      var idx = 0;
      var total = Math.min(scripts.length, 60);
      function processChunk() {
        var processed = 0;
        while (idx < total && processed < 8) {
          var sc = scripts[idx++];
          sc.setAttribute('data-omni-ff-ssr', '1');
          var txt = sc.textContent || '';
          if (txt.length > 20 && txt.length < 650000) {
            sniffJsonText(txt);
            processed++;
          }
        }
        if (idx < total) {
          runWhenIdle(processChunk, 800);
        }
      }
      runWhenIdle(processChunk, 800);
    } catch (_) {}
  }

  function detectSelfAccountFromDom() {
    if (selfHandle) return;
    try {
      if (platform === 'instagram') {
        tryFetchSelfByCookie();
        var navLinks = document.querySelectorAll('nav a[href], [role="navigation"] a[href], a[href]');
        for (var i = 0; i < navLinks.length && i < 160; i++) {
          var a = navLinks[i];
          var href = a.getAttribute('href') || '';
          var m = /^\/([a-z0-9._]{1,35})\/?(?:\?.*)?$/i.exec(href);
          if (!m) continue;
          var h = normalizeHandle(m[1]);
          if (!h) continue;
          var label = (a.innerText || a.textContent || '').trim();
          var aria = (a.getAttribute('aria-label') || '').trim();
          var img = a.querySelector('img[alt]');
          var alt = img ? (img.getAttribute('alt') || '') : '';
          var inNav = !!a.closest('nav, [role="navigation"]');
          var outsideContent = !a.closest('main, article, [role="main"], [role="dialog"], [role="grid"]');
          var altLower = alt.toLowerCase();
          var isOwnPicAlt = /(プロフィール写真|profile picture)/i.test(alt) &&
            (inNav || (outsideContent && altLower.indexOf(h) >= 0));
          if (/^(プロフィール|profile)$/i.test(label) ||
              /^(プロフィール|profile)$/i.test(aria) ||
              isOwnPicAlt) {
            setSelfHandle(h);
            return;
          }
        }
      } else if (platform === 'threads') {
        var tLinks = document.querySelectorAll('nav a[href^="/@"], [role="navigation"] a[href^="/@"], a[href^="/@"]');
        for (var j = 0; j < tLinks.length && j < 140; j++) {
          var ta = tLinks[j];
          var thref = ta.getAttribute('href') || '';
          var tm = /^\/@([a-z0-9._]{1,35})\/?(?:\?.*)?$/i.exec(thref);
          if (!tm) continue;
          var svg = ta.querySelector('svg[aria-label], [aria-label]');
          var sAria = svg ? (svg.getAttribute('aria-label') || '') : '';
          var tAria = ta.getAttribute('aria-label') || '';
          var tTxt = (ta.innerText || ta.textContent || '').trim();
          var tImg = ta.querySelector('img[alt]');
          var tAlt = tImg ? (tImg.getAttribute('alt') || '') : '';
          var tOutside = !ta.closest('main, article, [role="main"], [role="dialog"]');
          if (/^(プロフィール|profile)$/i.test(sAria) ||
              /^(プロフィール|profile)$/i.test(tAria) ||
              /^(プロフィール|profile)$/i.test(tTxt) ||
              (tOutside && /(プロフィール写真|profile picture)/i.test(tAlt))) {
            setSelfHandle(tm[1]);
            return;
          }
        }
      } else if (platform === 'bluesky') {
        try {
          var rawBsky = window.localStorage && window.localStorage.getItem('BSKY_STORAGE');
          if (rawBsky) {
            var parsedBsky = JSON.parse(rawBsky);
            var curAcc = parsedBsky && parsedBsky.session && parsedBsky.session.currentAccount;
            if (curAcc && typeof curAcc.did === 'string' && curAcc.did.indexOf('did:') === 0) {
              selfDid = curAcc.did;
            }
            if (curAcc && typeof curAcc.handle === 'string' && curAcc.handle) {
              var bNorm = normalizeHandle(curAcc.handle);
              if (bNorm && selfDid) bindUserId(bNorm, selfDid);
              setSelfHandle(curAcc.handle);
              return;
            }
            if (selfDid) {
              setSelfHandle(selfDid);
              return;
            }
          }
        } catch (_) {}
        var bLinks = document.querySelectorAll('a[data-testid="profileBtn"][href^="/profile/"], nav a[href^="/profile/"]');
        for (var k = 0; k < bLinks.length && k < 60; k++) {
          var ba = bLinks[k];
          var bhref = ba.getAttribute('href') || '';
          var bm = /^\/profile\/([^\/?#]+)\/?(?:\?.*)?$/i.exec(bhref);
          if (!bm) continue;
          var bAria = ba.getAttribute('aria-label') || '';
          var bTxt = (ba.innerText || ba.textContent || '').trim();
          if (ba.getAttribute('data-testid') === 'profileBtn' || /^(プロフィール|profile)$/i.test(bAria) || /^(プロフィール|profile)$/i.test(bTxt)) {
            setSelfHandle(bm[1]);
            return;
          }
        }
      } else {
        var gLinks = document.querySelectorAll('nav a[href], header a[href], [role="navigation"] a[href]');
        for (var g = 0; g < gLinks.length && g < 100; g++) {
          var ga = gLinks[g];
          var gAria = (ga.getAttribute('aria-label') || '').trim();
          var gTxt = (ga.innerText || ga.textContent || '').trim();
          var gTestId = (ga.getAttribute('data-testid') || ga.getAttribute('data-e2e') || '').toLowerCase();
          if (/^(プロフィール|マイページ|profile|my profile)$/i.test(gAria) ||
              /^(プロフィール|マイページ|profile|my profile)$/i.test(gTxt) ||
              gTestId.indexOf('profile') >= 0) {
            var gh = extractHandleFromLink(ga);
            if (gh) {
              setSelfHandle(gh);
              return;
            }
          }
        }
      }
    } catch (_) {}
  }

  function extractHandleFromPath(path) {
    if (!path) return '';
    if (platform === 'instagram') {
      var m = /^\/([a-z0-9._]{1,35})\/?$/i.exec(path);
      return m ? normalizeHandle(m[1]) : '';
    }
    if (platform === 'threads' || platform === 'tiktok' || platform === 'mixi2') {
      var tm = /^\/@([a-z0-9._]{1,35})\/?$/i.exec(path);
      return tm ? normalizeHandle(tm[1]) : '';
    }
    if (platform === 'bluesky') {
      var bm = /^\/profile\/([^\/?#]+)\/?$/i.exec(path);
      return bm ? normalizeHandle(bm[1]) : '';
    }
    if (platform === 'mastodon' || platform === 'misskey') {
      var mm = /^\/@([a-z0-9._-]+(?:@[a-z0-9.-]+\.[a-z]{2,})?)\/?$/i.exec(path);
      return mm ? normalizeHandle(mm[1]) : '';
    }
    if (platform === 'pixiv') {
      var pm = /^\/(?:en\/)?users\/(\d{1,16})\/?$/i.exec(path);
      return pm ? normalizeHandle(pm[1]) : '';
    }
    if (platform === 'reddit') {
      var rm = /^\/(?:u|user)\/([a-z0-9_-]{2,32})\/?$/i.exec(path);
      return rm ? normalizeHandle(rm[1]) : '';
    }
    if (platform === 'linkedin') {
      var lm = /^\/in\/([a-z0-9._-]{2,64})\/?$/i.exec(path);
      return lm ? normalizeHandle(lm[1]) : '';
    }
    if (platform === 'weibo') {
      var wm = /^\/(?:u|n)\/([a-z0-9._-]{2,32})\/?$/i.exec(path);
      return wm ? normalizeHandle(wm[1]) : '';
    }
    if (platform === 'tumblr') {
      var tbm = /^\/(?:blog\/view\/)?([a-z0-9-]{2,40})\/?$/i.exec(path);
      return tbm ? normalizeHandle(tbm[1]) : '';
    }
    if (platform === 'facebook' || platform === 'vk' || platform === 'pinterest' ||
        platform === 'twitch' || platform === 'behance' || platform === 'dribbble' ||
        platform === 'deviantart' || platform === 'x' || platform === 'ameba') {
      var sm = /^\/@?([a-z0-9._-]{2,40})\/?$/i.exec(path);
      return sm ? normalizeHandle(sm[1]) : '';
    }
    // generic: /@handle, /users/handle, /u/handle, /profile/handle
    var gm = /^\/(?:@|users\/|user\/|u\/|profile\/|profiles\/|in\/)([a-z0-9._-]{2,48})\/?$/i.exec(path);
    return gm ? normalizeHandle(gm[1]) : '';
  }

  function extractHandleFromLink(a) {
    if (!a || !a.getAttribute) return '';
    var href = a.getAttribute('href') || '';
    if (!href || href[0] === '#' || href.indexOf('javascript:') === 0) return '';
    var path = href;
    if (/^https?:\/\//i.test(href)) {
      try {
        var u = new URL(href);
        if (u.hostname.toLowerCase() !== host) return '';
        if (platform === 'facebook' && u.pathname === '/profile.php') {
          var fbId = u.searchParams.get('id');
          return fbId && /^\d{4,24}$/.test(fbId) ? normalizeHandle(fbId) : '';
        }
        path = u.pathname;
      } catch (_) { return ''; }
    } else {
      if (platform === 'facebook' && path.indexOf('/profile.php') === 0) {
        var fbM = /[?&]id=(\d{4,24})/i.exec(path);
        return fbM ? normalizeHandle(fbM[1]) : '';
      }
      var qIdx = path.indexOf('?');
      if (qIdx >= 0) path = path.slice(0, qIdx);
      var hIdx = path.indexOf('#');
      if (hIdx >= 0) path = path.slice(0, hIdx);
    }
    return extractHandleFromPath(path);
  }

  function getCurrentProfileHandleFromUrl() {
    try {
      var p = (window.location && window.location.pathname) || '';
      var h = extractHandleFromPath(p);
      if (h) return h;
      // サブパス付き (/handle/followers, /@handle/following, /profile/handle/followers 等)
      var stripped = p.replace(/\/(?:followers|following|follows|friends|posts|replies|media|likes|reels|tagged|mutuals|about|notes|bookmarks)(?:\/.*)?$/i, '');
      if (stripped && stripped !== p) {
        return extractHandleFromPath(stripped);
      }
    } catch (_) {}
    return '';
  }

  function detectSelfListPageContext() {
    try {
      var p = ((window.location && window.location.pathname) || '').toLowerCase();
      var full = p + ' ' + ((window.location && window.location.search) || '').toLowerCase();
      var owner = getCurrentProfileHandleFromUrl();
      var isSelfPage = !!(selfHandle && owner && owner === selfHandle);
      var isFollowersPath = /\/followers(?:\/|\?|$)|[?&]tab=followers/i.test(full);
      var isFollowingPath = /\/(?:following|follows)(?:\/|\?|$)|[?&]tab=following/i.test(full);
      if (isSelfPage && isFollowersPath) return 'self-followers';
      if (isSelfPage && isFollowingPath) return 'self-following';
      // モーダル（Instagram / Threads のフォロワー一覧ダイアログ等）判定
      var dlg = document.querySelector('[role="dialog"]');
      if (dlg && isSelfPage) {
        var headEl = dlg.querySelector('h1, h2, [role="heading"], header');
        var headTxt = headEl ? (headEl.textContent || '').trim() : '';
        if (/^(?:フォロワー|followers)$/i.test(headTxt)) return 'self-followers';
        if (/^(?:フォロー中|フォロー|following)$/i.test(headTxt)) return 'self-following';
      }
    } catch (_) {}
    return '';
  }

  function canActiveFetchPlatform() {
    return platform === 'instagram' || platform === 'threads' || platform === 'bluesky' ||
           platform === 'mastodon' || platform === 'misskey' || platform === 'tiktok' ||
           platform === 'pixiv';
  }

  function enqueueFetch(rawHandle, priority, forceRetry) {
    if (!canActiveFetchPlatform()) return;
    var h = normalizeHandle(rawHandle);
    if (!h) return;
    if (forceRetry) {
      delete failedMap[h];
      if (Date.now() < backoffUntil) backoffUntil = 0;
    } else {
      if (Date.now() < backoffUntil) return;
      if (failedMap[h] && Date.now() - failedMap[h] < 45000) return;
    }
    var existing = getStatsEntry(h);
    var needRel = h !== selfHandle && (!existing || existing.followsMe === null);
    if (!forceRetry && hasUsableStats(existing) && !needRel && (Date.now() - existing.ts) < CACHE_TTL_MS) {
      return;
    }
    if (!forceRetry && hasUsableStats(existing) && needRel) {
      scheduleRelBatch();
      if (platform !== 'instagram' && platform !== 'bluesky' && platform !== 'mastodon') return;
      if (userIdMap[h] || (platform === 'bluesky' && h.indexOf('did:') === 0)) return;
    }
    if (inFlight[h]) return;
    if (queuedSet[h]) {
      if (priority) {
        var idx = queue.indexOf(h);
        if (idx > 0) {
          queue.splice(idx, 1);
          queue.unshift(h);
        }
      }
      return;
    }
    queuedSet[h] = true;
    if (priority) queue.unshift(h);
    else queue.push(h);
    var maxQueue = isAccountFilterActive() ? 360 : 240;
    if (queue.length > maxQueue) {
      var dropped = queue.pop();
      if (dropped) delete queuedSet[dropped];
    }
    var maxW = platform === 'instagram' ? igConcurrency : 1;
    if (activeWorkers < maxW && !queueStartTimer) {
      queueStartTimer = setTimeout(function() {
        queueStartTimer = null;
        processQueue();
      }, platform === 'bluesky' ? 25 : 20);
    }
  }

  // Instagram / Bluesky / Mastodon の相互関係バッチ照会
  function scheduleRelBatch(delayOverride) {
    if (platform !== 'instagram' && platform !== 'bluesky' && platform !== 'mastodon') return;
    if (relBatchTimer || relBatchRunning) return;
    relBatchTimer = setTimeout(function() {
      relBatchTimer = null;
      runRelBatch();
    }, typeof delayOverride === 'number' ? delayOverride : 220);
  }

  function runRelBatch() {
    if (relBatchRunning || Date.now() < backoffUntil) return;
    var now = Date.now();
    var maxBatch = platform === 'instagram' ? 50 : 25;
    var targetHandles = [];
    var scopeRoot = document.querySelector('[role="dialog"]') || document;
    var rows = scopeRoot.querySelectorAll('[data-omni-ff-row], a[data-omni-ff-target="1"]');
    var seen = Object.create(null);
    var afOn = isAccountFilterActive();
    var passes = afOn ? 2 : 1;
    for (var pass = 0; pass < passes && targetHandles.length < maxBatch; pass++) {
      for (var i = 0; i < rows.length && targetHandles.length < maxBatch; i++) {
        var rowEl = rows[i];
        if (afOn && pass === 0) {
          var isPend = rowEl.getAttribute('data-omni-af-state') === 'pending' ||
            !!(rowEl.closest && rowEl.closest('[data-omni-af-state="pending"]'));
          if (!isPend) continue;
        }
        var h = rowEl.getAttribute('data-omni-ff-row') || rowEl.getAttribute('data-omni-ff-handle') || '';
        if (!h || h === selfHandle || seen[h]) continue;
        seen[h] = true;
        var e = getStatsEntry(h);
        if (e && e.followsMe !== null && e.iFollow !== null) continue;
        if (relQueriedMap[h] && now - relQueriedMap[h] < 120000) continue;
        if (!userIdMap[h] && !(platform === 'bluesky' && h.indexOf('did:') === 0)) continue;
        targetHandles.push(h);
      }
    }
    var curH = getCurrentProfileHandleFromUrl();
    if (curH && curH !== selfHandle && !seen[curH] && (userIdMap[curH] || (platform === 'bluesky' && curH.indexOf('did:') === 0))) {
      var ce = getStatsEntry(curH);
      if ((!ce || ce.followsMe === null || ce.iFollow === null) && (!relQueriedMap[curH] || now - relQueriedMap[curH] >= 120000)) {
        targetHandles.unshift(curH);
      }
    }
    if (targetHandles.length === 0) return;

    if (platform === 'bluesky') {
      if (!selfDid) {
        if (selfHandle) fetchBlueskySelfDid(selfHandle);
        return;
      }
      var dids = [];
      for (var bi = 0; bi < targetHandles.length; bi++) {
        var th = targetHandles[bi];
        var d = userIdMap[th] || (th.indexOf('did:') === 0 ? th : '');
        if (d && d.indexOf('did:') === 0 && d !== selfDid) {
          dids.push(d);
          relQueriedMap[th] = now;
        }
      }
      if (dids.length === 0) return;
      relBatchRunning = true;
      var qs = 'actor=' + encodeURIComponent(selfDid) + '&' + dids.map(function(x) { return 'others=' + encodeURIComponent(x); }).join('&');
      internalFetch('https://public.api.bsky.app/xrpc/app.bsky.graph.getRelationships?' + qs, {
        method: 'GET'
      }).then(function(res) {
        if (!res || !res.ok) return;
        return res.json().then(function(data) {
          if (data && Array.isArray(data.relationships)) {
            for (var r = 0; r < data.relationships.length; r++) {
              var rel = data.relationships[r];
              if (rel && rel.did) {
                var didKey = rel.did.toLowerCase();
                var bh = idToHandleMap[rel.did] || idToHandleMap[didKey];
                if (typeof rel.following === 'string') {
                  bindBlueskyFollowUri(bh || didKey, rel.following);
                }
                if (bh) recordRelation(bh, !!rel.following, !!rel.followedBy);
                recordRelation(didKey, !!rel.following, !!rel.followedBy);
              }
            }
          }
        }).catch(function() {});
      }).catch(function() {}).then(function() {
        relBatchRunning = false;
        if (isAccountFilterActive()) scheduleRenderBadges(40);
      });
      return;
    }

    if (platform === 'instagram') {
      var pks = [];
      for (var ii = 0; ii < targetHandles.length; ii++) {
        var pk = userIdMap[targetHandles[ii]];
        if (pk && /^\d{5,24}$/.test(pk)) {
          pks.push(pk);
          relQueriedMap[targetHandles[ii]] = now;
        }
      }
      if (pks.length === 0) return;
      relBatchRunning = true;
      var headers = buildIgHeaders();
      headers['content-type'] = 'application/x-www-form-urlencoded';
      internalFetch('/api/v1/friendships/show_many/', {
        method: 'POST',
        credentials: 'include',
        headers: headers,
        body: 'user_ids=' + encodeURIComponent(pks.join(','))
      }).then(function(res) {
        if (!res) return;
        if (res.status === 429) { backoffUntil = Date.now() + 45000; return; }
        if (!res.ok) return;
        return res.json().then(function(data) {
          extractFromJsonObject(data);
        }).catch(function() {});
      }).catch(function() {}).then(function() {
        setTimeout(function() {
          relBatchRunning = false;
          if (isAccountFilterActive()) scheduleRenderBadges(40);
        }, 600);
      });
      return;
    }

    if (platform === 'mastodon') {
      var mids = [];
      for (var mi = 0; mi < targetHandles.length; mi++) {
        var mid = userIdMap[targetHandles[mi]];
        if (mid) {
          mids.push(mid);
          relQueriedMap[targetHandles[mi]] = now;
        }
      }
      if (mids.length === 0) return;
      relBatchRunning = true;
      var mHeaders = { 'accept': 'application/json' };
      if (capturedHeaders['authorization']) mHeaders['authorization'] = capturedHeaders['authorization'];
      var mQs = mids.map(function(id) { return 'id[]=' + encodeURIComponent(id); }).join('&');
      internalFetch('/api/v1/accounts/relationships?' + mQs, {
        method: 'GET',
        credentials: 'include',
        headers: mHeaders
      }).then(function(res) {
        if (!res || !res.ok) return;
        return res.json().then(function(data) {
          extractFromJsonObject(data);
        }).catch(function() {});
      }).catch(function() {}).then(function() {
        setTimeout(function() {
          relBatchRunning = false;
          if (isAccountFilterActive()) scheduleRenderBadges(40);
        }, 500);
      });
    }
  }

  function fetchIgViaCapturedGql(handle) {
    var pk = userIdMap[handle];
    if (!pk || !capturedProfileGql) return Promise.resolve({ ok: false, rateLimited: false });
    try {
      var bodyParams = new URLSearchParams();
      for (var k in capturedProfileGql.baseParams) {
        bodyParams.set(k, capturedProfileGql.baseParams[k]);
      }
      var vars = Object.assign({}, capturedProfileGql.templateVars);
      vars[capturedProfileGql.idKey] = pk;
      bodyParams.set('variables', JSON.stringify(vars));
      var headers = buildIgHeaders();
      headers['content-type'] = 'application/x-www-form-urlencoded';
      if (capturedProfileGql.fname) headers['x-fb-friendly-name'] = capturedProfileGql.fname;
      return internalFetch(capturedProfileGql.url, {
        method: 'POST',
        credentials: 'include',
        headers: headers,
        body: bodyParams.toString()
      }).then(function(res) {
        if (res.status === 429) return { ok: false, rateLimited: true };
        if (!res.ok) return { ok: false, rateLimited: false };
        return res.text().then(function(txt) {
          sniffJsonText(txt);
          return { ok: hasUsableStats(statsMap[handle]), rateLimited: false };
        });
      }).catch(function() { return { ok: false, rateLimited: false }; });
    } catch (_) {
      return Promise.resolve({ ok: false, rateLimited: false });
    }
  }

  function fetchIgViaUserInfo(handle) {
    var pk = userIdMap[handle];
    if (!pk) return Promise.resolve({ ok: false, rateLimited: false });
    return internalFetch('/api/v1/users/' + encodeURIComponent(pk) + '/info/', {
      method: 'GET',
      credentials: 'include',
      headers: buildIgHeaders()
    }).then(function(res) {
      if (res.status === 429) return { ok: false, rateLimited: true };
      if (!res.ok) return { ok: false, rateLimited: false };
      return res.json().then(function(data) {
        extractFromJsonObject(data);
        return { ok: hasUsableStats(statsMap[handle]), rateLimited: false };
      }).catch(function() { return { ok: false, rateLimited: false }; });
    }).catch(function() { return { ok: false, rateLimited: false }; });
  }

  function fetchIgViaWebProfileInfo(handle, appId) {
    var enc = encodeURIComponent(handle);
    return internalFetch('/api/v1/users/web_profile_info/?username=' + enc, {
      method: 'GET',
      credentials: 'include',
      headers: buildIgHeaders(appId)
    }).then(function(res) {
      if (res.status === 429) return { ok: false, rateLimited: true };
      if (!res.ok || (res.redirected && String(res.url || '').indexOf('/accounts/login') >= 0)) {
        return { ok: false, rateLimited: false };
      }
      return res.json().then(function(data) {
        extractFromJsonObject(data);
        var u = data && data.data && data.data.user;
        if (u) {
          bindUserId(handle, u.id || u.pk);
          var flwrs = u.edge_followed_by && typeof u.edge_followed_by.count === 'number'
            ? u.edge_followed_by.count
            : (typeof u.follower_count === 'number' ? u.follower_count : null);
          var flwng = u.edge_follow && typeof u.edge_follow.count === 'number'
            ? u.edge_follow.count
            : (typeof u.following_count === 'number' ? u.following_count : null);
          var iFlw = typeof u.followed_by_viewer === 'boolean' ? u.followed_by_viewer : null;
          var flwsMe = typeof u.follows_viewer === 'boolean' ? u.follows_viewer : null;
          recordStats(handle, flwrs, flwng, null, typeof u.is_private === 'boolean' ? u.is_private : null, iFlw, flwsMe);
        }
        return { ok: hasUsableStats(statsMap[handle]), rateLimited: false };
      }).catch(function() { return { ok: false, rateLimited: false }; });
    }).catch(function() { return { ok: false, rateLimited: false }; });
  }

  function fetchIgViaHtml(handle, includeCreds) {
    var enc = encodeURIComponent(handle);
    return internalFetch('/' + enc + '/', {
      method: 'GET',
      credentials: includeCreds ? 'include' : 'omit',
      headers: { 'accept': 'text/html,application/xhtml+xml' }
    }).then(function(res) {
      if (res.status === 429) return { ok: false, rateLimited: true };
      if (!res.ok) return { ok: false, rateLimited: false };
      return res.text().then(function(html) {
        var ok = extractFromHtmlForHandle(html, handle);
        return { ok: ok || hasUsableStats(statsMap[handle]), rateLimited: false };
      });
    }).catch(function() { return { ok: false, rateLimited: false }; });
  }

  function fetchInstagramProfile(handle) {
    var primaryAppId = capturedHeaders['x-ig-app-id'] || '936619743392459';
    var altAppId = primaryAppId === '1217981644879628' ? '936619743392459' : '1217981644879628';
    var now = Date.now();
    var allRoutes = [];
    if (userIdMap[handle] && capturedProfileGql) allRoutes.push({ name: 'gql', fn: function() { return fetchIgViaCapturedGql(handle); } });
    if (userIdMap[handle]) allRoutes.push({ name: 'user_info', fn: function() { return fetchIgViaUserInfo(handle); } });
    allRoutes.push({ name: 'web_info_1', fn: function() { return fetchIgViaWebProfileInfo(handle, primaryAppId); } });
    allRoutes.push({ name: 'web_info_2', fn: function() { return fetchIgViaWebProfileInfo(handle, altAppId); } });
    allRoutes.push({ name: 'html_inc', fn: function() { return fetchIgViaHtml(handle, true); } });
    allRoutes.push({ name: 'html_omit', fn: function() { return fetchIgViaHtml(handle, false); } });

    var routes = allRoutes.filter(function(r) {
      return !deadRouteUntil[r.name] || now >= deadRouteUntil[r.name];
    });
    if (routes.length === 0) routes = allRoutes;

    if (preferredIgRoute) {
      routes.sort(function(a, b) {
        if (a.name === preferredIgRoute) return -1;
        if (b.name === preferredIgRoute) return 1;
        return 0;
      });
    }

    var idx = 0;
    function nextRoute() {
      if (idx >= routes.length) {
        consecutiveFailures++;
        failedMap[handle] = Date.now();
        if (consecutiveFailures >= 4) {
          backoffUntil = Date.now() + 25000;
          consecutiveFailures = 0;
        }
        scheduleRenderBadges();
        return Promise.resolve();
      }
      var r = routes[idx++];
      return r.fn().then(function(res) {
        if (res && res.ok) {
          preferredIgRoute = r.name;
          routeFailCount[r.name] = 0;
          delete deadRouteUntil[r.name];
          consecutiveFailures = 0;
          if (handle !== selfHandle && statsMap[handle] && statsMap[handle].followsMe === null && userIdMap[handle]) {
            scheduleRelBatch(120);
          }
          return;
        }
        if (res && res.rateLimited) {
          igConcurrency = 1;
          backoffUntil = Date.now() + 45000;
          failedMap[handle] = Date.now();
          scheduleRenderBadges();
          return;
        }
        routeFailCount[r.name] = (routeFailCount[r.name] || 0) + 1;
        if (routeFailCount[r.name] >= 2) {
          deadRouteUntil[r.name] = Date.now() + 180000;
          routeFailCount[r.name] = 0;
        }
        return nextRoute();
      });
    }
    return nextRoute();
  }

  function fetchThreadsProfile(handle) {
    var enc = encodeURIComponent(handle);
    function tryHtml(includeCreds) {
      return internalFetch('/@' + enc, {
        method: 'GET',
        credentials: includeCreds ? 'include' : 'omit',
        headers: { 'accept': 'text/html,application/xhtml+xml' }
      }).then(function(res) {
        if (res.status === 429) return { ok: false, rateLimited: true };
        if (!res.ok) return { ok: false, rateLimited: false };
        return res.text().then(function(html) {
          var ok = extractFromHtmlForHandle(html, handle);
          return { ok: ok || hasUsableStats(statsMap[handle]), rateLimited: false };
        });
      }).catch(function() { return { ok: false, rateLimited: false }; });
    }
    var chain = (userIdMap[handle] && capturedProfileGql)
      ? fetchIgViaCapturedGql(handle)
      : Promise.resolve({ ok: false, rateLimited: false });
    return chain.then(function(r0) {
      if (r0 && r0.ok) { consecutiveFailures = 0; return; }
      if (r0 && r0.rateLimited) { backoffUntil = Date.now() + 50000; failedMap[handle] = Date.now(); scheduleRenderBadges(); return; }
      return tryHtml(true).then(function(r1) {
        if (r1 && r1.ok) { consecutiveFailures = 0; return; }
        if (r1 && r1.rateLimited) { backoffUntil = Date.now() + 50000; failedMap[handle] = Date.now(); scheduleRenderBadges(); return; }
        return tryHtml(false).then(function(r2) {
          if (r2 && r2.ok) { consecutiveFailures = 0; return; }
          if (r2 && r2.rateLimited) backoffUntil = Date.now() + 50000;
          failedMap[handle] = Date.now();
          scheduleRenderBadges();
        });
      });
    });
  }

  function recordBlueskyProfile(p, requestedKey, resolvedSet) {
    if (!p || typeof p !== 'object') return '';
    var nh = p.handle ? normalizeHandle(p.handle) : '';
    var didRaw = typeof p.did === 'string' && p.did.indexOf('did:') === 0 ? p.did.trim() : '';
    var didNorm = didRaw ? didRaw.toLowerCase() : '';
    if (nh && didRaw) {
      bindUserId(nh, didRaw);
    }
    if (didRaw && ((nh && nh === selfHandle) || (selfDid && didNorm === selfDid.toLowerCase()))) {
      selfDid = didRaw;
    }
    if (p.viewer && typeof p.viewer === 'object' && typeof p.viewer.following === 'string') {
      bindBlueskyFollowUri(nh || didNorm, p.viewer.following);
    }
    var rel = extractRelationFromObject(p);
    if (nh) {
      recordStats(nh, p.followersCount, p.followsCount, null, null, rel.iFollow, rel.followsMe);
      if (resolvedSet) resolvedSet[nh] = true;
    }
    if (didNorm && didNorm !== nh) {
      recordStats(didNorm, p.followersCount, p.followsCount, null, null, rel.iFollow, rel.followsMe);
      if (resolvedSet) resolvedSet[didNorm] = true;
    }
    if (requestedKey && requestedKey !== nh && requestedKey !== didNorm) {
      recordStats(requestedKey, p.followersCount, p.followsCount, null, null, rel.iFollow, rel.followsMe);
      if (resolvedSet) resolvedSet[requestedKey] = true;
    }
    return (didRaw && didRaw !== selfDid) ? didRaw : '';
  }

  function fetchBlueskySingleFallback(handle) {
    var actor = (userIdMap[handle] && userIdMap[handle].indexOf('did:') === 0) ? userIdMap[handle] : handle;
    return internalFetch('https://public.api.bsky.app/xrpc/app.bsky.actor.getProfile?actor=' + encodeURIComponent(actor), {
      method: 'GET'
    }).then(function(res) {
      if (!res) { failedMap[handle] = Date.now(); return; }
      if (res.status === 429) { backoffUntil = Date.now() + 30000; return; }
      if (!res.ok) { failedMap[handle] = Date.now(); return; }
      return res.json().then(function(p) {
        if (p && (p.handle || p.did)) {
          var d = recordBlueskyProfile(p, handle, null);
          if (selfDid && d) {
            scheduleRelBatch(80);
          } else if (selfHandle && !selfDid) {
            fetchBlueskySelfDid(selfHandle);
          }
        } else {
          failedMap[handle] = Date.now();
        }
      }).catch(function() { failedMap[handle] = Date.now(); });
    }).catch(function() { failedMap[handle] = Date.now(); });
  }

  function fetchBlueskyBatch(handles) {
    if (!handles || handles.length === 0) return Promise.resolve();
    var qs = handles.map(function(h) { return 'actors=' + encodeURIComponent(h); }).join('&');
    return internalFetch('https://public.api.bsky.app/xrpc/app.bsky.actor.getProfiles?' + qs, {
      method: 'GET'
    }).then(function(res) {
      if (!res) {
        for (var ni = 0; ni < handles.length; ni++) failedMap[handles[ni]] = Date.now();
        return;
      }
      if (res.status === 429) {
        backoffUntil = Date.now() + 30000;
        return;
      }
      if (!res.ok) {
        if (handles.length > 1) {
          var mid = Math.ceil(handles.length / 2);
          var left = handles.slice(0, mid);
          var right = handles.slice(mid);
          return fetchBlueskyBatch(left).then(function() {
            if (Date.now() < backoffUntil) return;
            return fetchBlueskyBatch(right);
          });
        }
        return fetchBlueskySingleFallback(handles[0]);
      }
      return res.json().then(function(data) {
        var dids = [];
        var resolvedSet = Object.create(null);
        if (data && Array.isArray(data.profiles)) {
          for (var i = 0; i < data.profiles.length; i++) {
            var d = recordBlueskyProfile(data.profiles[i], null, resolvedSet);
            if (d) dids.push(d);
          }
        }
        var missingSingle = [];
        for (var m = 0; m < handles.length; m++) {
          var reqH = handles[m];
          var mappedDid = userIdMap[reqH] ? userIdMap[reqH].toLowerCase() : '';
          var mappedHandle = idToHandleMap[reqH] || '';
          if (!resolvedSet[reqH] && !(mappedDid && resolvedSet[mappedDid]) && !(mappedHandle && resolvedSet[mappedHandle])) {
            if (mappedDid && mappedDid.indexOf('did:') === 0 && missingSingle.length < 3) {
              missingSingle.push(reqH);
            } else {
              failedMap[reqH] = Date.now();
            }
          }
        }
        var postChain = Promise.resolve();
        if (missingSingle.length > 0) {
          postChain = missingSingle.reduce(function(acc, mh) {
            return acc.then(function() { return fetchBlueskySingleFallback(mh); });
          }, postChain);
        }
        if (selfDid && dids.length > 0) {
          var rQs = 'actor=' + encodeURIComponent(selfDid) + '&' + dids.slice(0, 25).map(function(d) { return 'others=' + encodeURIComponent(d); }).join('&');
          postChain = postChain.then(function() {
            return internalFetch('https://public.api.bsky.app/xrpc/app.bsky.graph.getRelationships?' + rQs, {
              method: 'GET'
            }).then(function(rRes) {
              if (!rRes || !rRes.ok) return;
              return rRes.json().then(function(rData) {
                if (rData && Array.isArray(rData.relationships)) {
                  for (var r = 0; r < rData.relationships.length; r++) {
                    var rel = rData.relationships[r];
                    if (rel && rel.did) {
                      var didKey = rel.did.toLowerCase();
                      var bh = idToHandleMap[rel.did] || idToHandleMap[didKey];
                      if (typeof rel.following === 'string') {
                        bindBlueskyFollowUri(bh || didKey, rel.following);
                      }
                      if (bh) recordRelation(bh, !!rel.following, !!rel.followedBy);
                      recordRelation(didKey, !!rel.following, !!rel.followedBy);
                    }
                  }
                }
              }).catch(function() {});
            }).catch(function() {});
          });
        } else if (selfHandle && !selfDid) {
          fetchBlueskySelfDid(selfHandle);
        }
        return postChain;
      });
    }).catch(function() {
      for (var ci = 0; ci < handles.length; ci++) failedMap[handles[ci]] = Date.now();
    });
  }

  function fetchMastodonProfile(handle) {
    var headers = { 'accept': 'application/json' };
    if (capturedHeaders['authorization']) headers['authorization'] = capturedHeaders['authorization'];
    return internalFetch('/api/v1/accounts/lookup?acct=' + encodeURIComponent(handle), {
      method: 'GET',
      credentials: 'include',
      headers: headers
    }).then(function(res) {
      if (res.status === 429) { backoffUntil = Date.now() + 45000; return; }
      if (!res.ok) { failedMap[handle] = Date.now(); return; }
      return res.json().then(function(acc) {
        if (acc && acc.id) {
          bindUserId(handle, acc.id);
          recordStats(handle, acc.followers_count, acc.following_count, null, typeof acc.locked === 'boolean' ? acc.locked : null, null, null);
          scheduleRelBatch();
        }
      }).catch(function() {});
    }).catch(function() { failedMap[handle] = Date.now(); });
  }

  function fetchMisskeyProfile(handle) {
    var parts = handle.split('@');
    var payload = { username: parts[0], host: parts.length > 1 ? parts[1] : null };
    if (capturedMisskeyToken) payload.i = capturedMisskeyToken;
    return internalFetch('/api/users/show', {
      method: 'POST',
      credentials: 'include',
      headers: { 'content-type': 'application/json', 'accept': 'application/json' },
      body: JSON.stringify(payload)
    }).then(function(res) {
      if (res.status === 429) { backoffUntil = Date.now() + 45000; return; }
      if (!res.ok) { failedMap[handle] = Date.now(); return; }
      return res.json().then(function(u) {
        if (u && u.id) {
          bindUserId(handle, u.id);
          recordStats(
            handle,
            u.followersCount,
            u.followingCount,
            u.notesCount,
            typeof u.isLocked === 'boolean' ? u.isLocked : null,
            typeof u.isFollowing === 'boolean' ? u.isFollowing : null,
            typeof u.isFollowed === 'boolean' ? u.isFollowed : null
          );
        }
      }).catch(function() {});
    }).catch(function() { failedMap[handle] = Date.now(); });
  }

  function fetchTikTokProfile(handle) {
    return internalFetch('/@' + encodeURIComponent(handle), {
      method: 'GET',
      credentials: 'include',
      headers: { 'accept': 'text/html,application/xhtml+xml' }
    }).then(function(res) {
      if (res.status === 429) { backoffUntil = Date.now() + 45000; return; }
      if (!res.ok) { failedMap[handle] = Date.now(); return; }
      return res.text().then(function(html) {
        if (!extractFromHtmlForHandle(html, handle)) {
          failedMap[handle] = Date.now();
        }
      });
    }).catch(function() { failedMap[handle] = Date.now(); });
  }

  function fetchPixivProfile(handle) {
    if (!/^\d{1,16}$/.test(handle)) return Promise.resolve();
    return internalFetch('/ajax/user/' + encodeURIComponent(handle) + '?full=1', {
      method: 'GET',
      credentials: 'include',
      headers: { 'accept': 'application/json' }
    }).then(function(res) {
      if (res.status === 429) { backoffUntil = Date.now() + 45000; return; }
      if (!res.ok) { failedMap[handle] = Date.now(); return; }
      return res.json().then(function(data) {
        var b = data && data.body;
        if (b && typeof b === 'object') {
          var flwng = typeof b.following === 'number' ? b.following : null;
          var iFlw = typeof b.isFollowed === 'boolean' ? b.isFollowed : null;
          var flwsMe = typeof b.isMypixiv === 'boolean' && b.isMypixiv ? true : null;
          recordStats(handle, null, flwng, null, null, iFlw, flwsMe);
        }
      }).catch(function() {});
    }).catch(function() { failedMap[handle] = Date.now(); });
  }

  function processQueue() {
    if (queue.length === 0 || Date.now() < backoffUntil) return;

    if (platform === 'bluesky') {
      if (activeWorkers > 0) return;
      activeWorkers++;
      var batch = queue.splice(0, 25);
      for (var i = 0; i < batch.length; i++) {
        delete queuedSet[batch[i]];
        inFlight[batch[i]] = true;
      }
      var doneBatch = function() {
        for (var j = 0; j < batch.length; j++) delete inFlight[batch[j]];
        scheduleRenderBadges(30);
        setTimeout(function() {
          activeWorkers = Math.max(0, activeWorkers - 1);
          processQueue();
        }, 140);
      };
      Promise.resolve(fetchBlueskyBatch(batch)).then(doneBatch, doneBatch);
      return;
    }

    var maxW = platform === 'instagram' ? igConcurrency : 1;
    while (activeWorkers < maxW && queue.length > 0 && Date.now() >= backoffUntil) {
      (function() {
        var handle = queue.shift();
        delete queuedSet[handle];
        inFlight[handle] = true;
        activeWorkers++;
        scheduleRenderBadges();
        var req;
        var delayMs = 420;
        if (platform === 'instagram') { req = fetchInstagramProfile(handle); delayMs = 240; }
        else if (platform === 'threads') { req = fetchThreadsProfile(handle); delayMs = 520; }
        else if (platform === 'mastodon') { req = fetchMastodonProfile(handle); delayMs = 240; }
        else if (platform === 'misskey') { req = fetchMisskeyProfile(handle); delayMs = 260; }
        else if (platform === 'tiktok') { req = fetchTikTokProfile(handle); delayMs = 680; }
        else if (platform === 'pixiv') { req = fetchPixivProfile(handle); delayMs = 320; }
        else { req = Promise.resolve(); delayMs = 300; }
        var doneSingle = function() {
          delete inFlight[handle];
          if (isAccountFilterActive()) scheduleRenderBadges(40);
          setTimeout(function() {
            activeWorkers = Math.max(0, activeWorkers - 1);
            processQueue();
          }, delayMs);
        };
        Promise.resolve(req).then(doneSingle, doneSingle);
      })();
    }
  }

  function detectPageTheme() {
    try {
      var bg = window.getComputedStyle(document.body || document.documentElement).backgroundColor || '';
      var m = /rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)/.exec(bg);
      var mode = 'dark';
      if (m) {
        var r = parseInt(m[1], 10);
        var g = parseInt(m[2], 10);
        var b = parseInt(m[3], 10);
        var aMatch = /rgba\(\s*\d+\s*,\s*\d+\s*,\s*\d+\s*,\s*([0-9.]+)/.exec(bg);
        var alpha = aMatch ? parseFloat(aMatch[1]) : 1;
        if (alpha > 0.1) {
          var lum = (0.299 * r + 0.587 * g + 0.114 * b) / 255;
          mode = lum >= 0.5 ? 'light' : 'dark';
        }
      } else if (window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches) {
        mode = 'light';
      }
      if (mode !== appliedThemeMode) {
        appliedThemeMode = mode;
        document.documentElement.setAttribute('data-omni-ff-theme', mode);
      }
    } catch (_) {}
  }

  function ensureStyles() {
    detectPageTheme();
    if (document.getElementById('omni-ff-style')) return;
    var style = document.createElement('style');
    style.id = 'omni-ff-style';
    style.textContent =
      '.omni-ff-wrap{' +
      'display:inline-flex;align-items:center;flex-wrap:wrap;gap:3px;margin-left:4px;' +
      'vertical-align:middle;line-height:1.25;user-select:none;letter-spacing:0;' +
      '}' +
      '.omni-ff-wrap.is-row{' +
      'display:flex;margin:2px 0 0 0;max-width:100%;width:fit-content;' +
      '}' +
      '.omni-ff-wrap.is-row.is-below{' +
      'width:auto;max-width:100%;box-sizing:border-box;margin:3px 0 2px 0;' +
      'align-self:stretch;justify-self:stretch;grid-column:1/-1;order:9999;' +
      '}' +
      '.omni-ff-wrap.is-row.is-overlay{' +
      'position:absolute;left:0;right:0;bottom:2px;margin:0;width:auto;max-width:none;' +
      'box-sizing:border-box;z-index:2;' +
      '}' +
      '[data-omni-ff-padrow="1"]{padding-bottom:var(--omni-ff-pad,20px) !important;}' +
      '[data-omni-ff-posrel="1"]{position:relative !important;}' +
      '.omni-ff-wrap.is-row.is-push{max-width:none;}' +
      '.omni-ff-wrap.is-row.is-raised{' +
      'position:relative;z-index:5;padding:1px;border-radius:9px;background:rgba(15,23,42,0.88);' +
      '}' +
      'html[data-omni-ff-theme="light"] .omni-ff-wrap.is-row.is-raised{background:rgba(255,255,255,0.92);}' +
      '.omni-ff-wrap.is-profile-banner{' +
      'display:inline-flex;margin:4px 0 4px 8px;' +
      '}' +
      '.omni-ff-badge{' +
      'display:inline-flex;align-items:center;gap:2px;padding:1px 5px;' +
      'border-radius:999px;font-size:10px;font-weight:600;line-height:1.3;' +
      'background:rgba(21,156,171,0.16);border:1px solid rgba(21,156,171,0.46);' +
      'color:inherit;white-space:nowrap;opacity:0.95;pointer-events:none;' +
      '}' +
      '.omni-ff-wrap.is-row .omni-ff-badge{pointer-events:auto;cursor:pointer;}' +
      '.omni-ff-badge.is-link{' +
      'pointer-events:auto;cursor:pointer;position:relative;' +
      'transition:transform 90ms ease-out,filter 90ms ease-out;' +
      '}' +
      '.omni-ff-badge.is-link::after{' +
      'content:\"\";position:absolute;left:-3px;right:-3px;top:-4px;bottom:-4px;' +
      '}' +
      '.omni-ff-badge.is-link:hover{filter:brightness(1.18);text-decoration:underline;}' +
      '.omni-ff-badge.is-link:active{transform:scale(0.94);filter:brightness(1.25);}' +
      '@keyframes omni-ff-open-pop{' +
      '0%{transform:scale(0.9);box-shadow:0 0 0 0 rgba(56,189,248,0.75);}' +
      '100%{transform:scale(1);box-shadow:0 0 0 7px rgba(56,189,248,0);}' +
      '}' +
      '.omni-ff-badge.is-opening{animation:omni-ff-open-pop 360ms ease-out;}' +
      '.omni-ff-badge.is-heavy-icon{padding:1px 6px;font-size:12px;line-height:1.2;}' +
      '.omni-ff-badge.is-pending{' +
      'background:rgba(148,163,184,0.12);border-color:rgba(148,163,184,0.32);opacity:0.72;' +
      '}' +
      '.omni-ff-badge.is-retry{' +
      'background:rgba(148,163,184,0.16);border:1px dashed rgba(148,163,184,0.55);opacity:0.86;' +
      '}' +
      '.omni-ff-badge.is-following-heavy{' +
      'background:rgba(245,158,11,0.24);border:1.5px solid rgba(245,158,11,0.9);' +
      'color:#fcd34d;font-weight:700;opacity:1;' +
      '}' +
      'html[data-omni-ff-theme="light"] .omni-ff-badge.is-following-heavy{' +
      'background:rgba(245,158,11,0.20);border-color:#d97706;color:#92400e;' +
      '}' +
      '.omni-ff-rel{' +
      'display:inline-flex;align-items:center;gap:2px;padding:1px 5px;' +
      'border-radius:999px;font-size:10px;font-weight:700;line-height:1.3;' +
      'white-space:nowrap;pointer-events:none;' +
      '}' +
      '.omni-ff-rel.is-mutual{' +
      'background:rgba(16,185,129,0.22);border:1px solid rgba(16,185,129,0.82);color:#34d399;' +
      '}' +
      'html[data-omni-ff-theme="light"] .omni-ff-rel.is-mutual{' +
      'background:rgba(16,185,129,0.16);border-color:#059669;color:#047857;' +
      '}' +
      '.omni-ff-rel.is-oneway{' +
      'background:rgba(244,63,94,0.22);border:1px solid rgba(244,63,94,0.8);color:#fda4af;' +
      '}' +
      'html[data-omni-ff-theme="light"] .omni-ff-rel.is-oneway{' +
      'background:rgba(244,63,94,0.14);border-color:#e11d48;color:#be123c;' +
      '}' +
      '.omni-ff-rel.is-follower{' +
      'background:rgba(99,102,241,0.22);border:1px solid rgba(129,140,248,0.8);color:#a5b4fc;' +
      '}' +
      'html[data-omni-ff-theme="light"] .omni-ff-rel.is-follower{' +
      'background:rgba(99,102,241,0.14);border-color:#4f46e5;color:#3730a3;' +
      '}' +
      '.omni-ff-hist{' +
      'display:inline-flex;align-items:center;gap:2px;padding:1px 5px;' +
      'border-radius:999px;font-size:10px;font-weight:700;line-height:1.3;' +
      'white-space:nowrap;pointer-events:none;' +
      'background:rgba(168,85,247,0.24);border:1px solid rgba(192,132,252,0.88);color:#e9d5ff;' +
      '}' +
      'html[data-omni-ff-theme="light"] .omni-ff-hist{' +
      'background:rgba(124,58,237,0.14);border-color:#7c3aed;color:#5b21b6;' +
      '}' +
      '.omni-ff-hist.is-other,.omni-ff-hist.is-other-active{' +
      'background:rgba(217,70,239,0.22);border:1px solid rgba(232,121,249,0.86);color:#f5d0fe;' +
      '}' +
      'html[data-omni-ff-theme="light"] .omni-ff-hist.is-other,' +
      'html[data-omni-ff-theme="light"] .omni-ff-hist.is-other-active{' +
      'background:rgba(162,28,175,0.12);border-color:#a21caf;color:#86198f;' +
      '}' +
      '.omni-ff-hist.is-requested{' +
      'background:rgba(139,92,246,0.26);border:1px dashed rgba(196,181,253,0.92);color:#ede9fe;' +
      '}' +
      'html[data-omni-ff-theme="light"] .omni-ff-hist.is-requested{' +
      'background:rgba(124,58,237,0.12);border:1px dashed #7c3aed;color:#5b21b6;' +
      '}' +
      '[data-omni-ff-heavy="1"]{' +
      'box-shadow:inset 3px 0 0 rgba(245,158,11,0.9) !important;' +
      'background-color:rgba(245,158,11,0.06) !important;' +
      '}' +
      '[data-omni-ff-row][data-omni-ff-history="self"],' +
      '[data-omni-ff-row][data-omni-ff-history="both"]{' +
      'box-shadow:inset 3px 0 0 rgba(168,85,247,0.92) !important;' +
      'background-color:rgba(168,85,247,0.11) !important;' +
      '}' +
      '[data-omni-ff-row][data-omni-ff-history="other"]{' +
      'box-shadow:inset 3px 0 0 rgba(217,70,239,0.92) !important;' +
      'background-color:rgba(217,70,239,0.10) !important;' +
      '}' +
      'html[data-omni-ff-theme="light"] [data-omni-ff-row][data-omni-ff-history="self"],' +
      'html[data-omni-ff-theme="light"] [data-omni-ff-row][data-omni-ff-history="both"]{' +
      'box-shadow:inset 3px 0 0 #7c3aed !important;' +
      'background-color:rgba(124,58,237,0.08) !important;' +
      '}' +
      'html[data-omni-ff-theme="light"] [data-omni-ff-row][data-omni-ff-history="other"]{' +
      'box-shadow:inset 3px 0 0 #a21caf !important;' +
      'background-color:rgba(162,28,175,0.07) !important;' +
      '}' +
      '[data-omni-ff-row][data-omni-ff-heavy="1"][data-omni-ff-history="self"],' +
      '[data-omni-ff-row][data-omni-ff-heavy="1"][data-omni-ff-history="both"]{' +
      'box-shadow:inset 3px 0 0 rgba(168,85,247,0.95),inset 6px 0 0 rgba(245,158,11,0.92) !important;' +
      '}' +
      '[data-omni-ff-row][data-omni-ff-heavy="1"][data-omni-ff-history="other"]{' +
      'box-shadow:inset 3px 0 0 rgba(217,70,239,0.95),inset 6px 0 0 rgba(245,158,11,0.92) !important;' +
      '}' +
      '[data-omni-ff-name-hist="self"],[data-omni-ff-name-hist="both"],[data-omni-ff-name-hist="self-active"],' +
      '[data-omni-ff-name-hist="self"] span,[data-omni-ff-name-hist="both"] span,[data-omni-ff-name-hist="self-active"] span,' +
      'a[data-omni-ff-link-hist="self"],a[data-omni-ff-link-hist="both"],a[data-omni-ff-link-hist="self-active"],' +
      'a[data-omni-ff-link-hist="self"] span,a[data-omni-ff-link-hist="both"] span,a[data-omni-ff-link-hist="self-active"] span{' +
      'color:#d8b4fe !important;' +
      '}' +
      '[data-omni-ff-name-hist="other"],[data-omni-ff-name-hist="other-active"],' +
      '[data-omni-ff-name-hist="other"] span,[data-omni-ff-name-hist="other-active"] span,' +
      'a[data-omni-ff-link-hist="other"],a[data-omni-ff-link-hist="other-active"],' +
      'a[data-omni-ff-link-hist="other"] span,a[data-omni-ff-link-hist="other-active"] span{' +
      'color:#f0abfc !important;' +
      '}' +
      'html[data-omni-ff-theme="light"] [data-omni-ff-name-hist="self"],' +
      'html[data-omni-ff-theme="light"] [data-omni-ff-name-hist="both"],' +
      'html[data-omni-ff-theme="light"] [data-omni-ff-name-hist="self-active"],' +
      'html[data-omni-ff-theme="light"] [data-omni-ff-name-hist="self"] span,' +
      'html[data-omni-ff-theme="light"] [data-omni-ff-name-hist="both"] span,' +
      'html[data-omni-ff-theme="light"] [data-omni-ff-name-hist="self-active"] span,' +
      'html[data-omni-ff-theme="light"] a[data-omni-ff-link-hist="self"],' +
      'html[data-omni-ff-theme="light"] a[data-omni-ff-link-hist="both"],' +
      'html[data-omni-ff-theme="light"] a[data-omni-ff-link-hist="self-active"],' +
      'html[data-omni-ff-theme="light"] a[data-omni-ff-link-hist="self"] span,' +
      'html[data-omni-ff-theme="light"] a[data-omni-ff-link-hist="both"] span,' +
      'html[data-omni-ff-theme="light"] a[data-omni-ff-link-hist="self-active"] span{' +
      'color:#7c3aed !important;' +
      '}' +
      'html[data-omni-ff-theme="light"] [data-omni-ff-name-hist="other"],' +
      'html[data-omni-ff-theme="light"] [data-omni-ff-name-hist="other-active"],' +
      'html[data-omni-ff-theme="light"] [data-omni-ff-name-hist="other"] span,' +
      'html[data-omni-ff-theme="light"] [data-omni-ff-name-hist="other-active"] span,' +
      'html[data-omni-ff-theme="light"] a[data-omni-ff-link-hist="other"],' +
      'html[data-omni-ff-theme="light"] a[data-omni-ff-link-hist="other-active"],' +
      'html[data-omni-ff-theme="light"] a[data-omni-ff-link-hist="other"] span,' +
      'html[data-omni-ff-theme="light"] a[data-omni-ff-link-hist="other-active"] span{' +
      'color:#a21caf !important;' +
      '}' +
      '[data-omni-ff-btn-hist="1"]{' +
      'outline:2px solid rgba(192,132,252,0.95) !important;' +
      'outline-offset:1px !important;' +
      'box-shadow:0 0 0 3px rgba(168,85,247,0.28) !important;' +
      '}' +
      'html[data-omni-ff-theme="light"] [data-omni-ff-btn-hist="1"]{' +
      'outline-color:#7c3aed !important;' +
      'box-shadow:0 0 0 3px rgba(124,58,237,0.22) !important;' +
      '}' +
      'html.omni-af-active [data-omni-af-state="hide"],' +
      'html.omni-af-active [data-omni-af-state="pending"]{' +
      'display:none !important;' +
      '}' +
      'html.omni-af-active [data-omni-af-state="hide"][data-omni-af-tail-probe="1"]{' +
      'display:block !important;height:1px !important;min-height:1px !important;max-height:1px !important;' +
      'overflow:hidden !important;opacity:0 !important;pointer-events:none !important;margin:0 !important;padding:0 !important;border:0 !important;' +
      '}';
    (document.head || document.documentElement).appendChild(style);
  }

  function formatBadgeDisplay(entry, handle, includePosts) {
    var relKind = computeRelation(entry, handle);
    var relText = '';
    var relTitle = '';
    if (relKind === 'mutual') {
      relText = '⇄ 相互';
      relTitle = '相互フォロー中（お互いにフォローしています）';
    } else if (relKind === 'oneway') {
      var fTs = getFollowedAtTs(handle);
      var elapsed = fTs ? formatOnewayElapsedCompact(fTs) : '';
      relText = elapsed ? ('→ 片思い ' + elapsed) : '→ 片思い';
      var detail = fTs ? formatOnewayElapsedDetail(fTs) : '';
      relTitle = detail
        ? ('片思い中（相手からフォローバックされていません）\n' + detail)
        : '片思い中（相手からフォローバックされていません）';
    } else if (relKind === 'follower') {
      relText = '← フォロワー';
      relTitle = '相手があなたをフォローしています（未フォローバック）';
    }

    var hist = getFollowHistoryEntry(handle);
    var histKind = '';
    var histText = '';
    var histTitle = '';
    var historyAttr = '';
    var isCurrentlyFollowing = relKind === 'mutual' || relKind === 'oneway';

    if (hist) {
      var selfDate = hist.self ? formatHistoryDateCompact(hist.self.ts) : '';
      var otherDate = hist.other ? formatHistoryDateCompact(hist.other.ts) : '';
      var otherAccs = (hist.other && hist.other.accounts && hist.other.accounts.length)
        ? hist.other.accounts.join(', ')
        : '別アカウント';

      if (hist.pendingRequest && !isCurrentlyFollowing) {
        histKind = 'requested';
        histText = hist.other ? '⏳ 申請中·他垢' : '⏳ リクエスト中';
        histTitle = 'フォローリクエスト承認待ち（フォロー試行を記録済み' + (selfDate ? ': ' + selfDate : '') + '）';
        if (hist.other) {
          histTitle += '\n別アカウントでもフォロー済み: ' + otherAccs + (otherDate ? ' (' + otherDate + ')' : '');
        }
        historyAttr = hist.other ? 'both' : 'self';
      } else if (!isCurrentlyFollowing) {
        if (hist.self && hist.other) {
          histKind = 'both';
          histText = hist.self.s === 'r' ? '✓ 申請歴·他垢' : '✓ フォロー歴·他垢';
          histTitle = (hist.self.s === 'r'
            ? 'このアカウントで過去にフォロー申請済み（不承認または取消済み）'
            : 'このアカウントで過去にフォロー済み（現在は未フォロー）') +
            (selfDate ? ': ' + selfDate : '') +
            '\n別アカウントでもフォロー済み: ' + otherAccs + (otherDate ? ' (' + otherDate + ')' : '');
          historyAttr = 'both';
        } else if (hist.self) {
          histKind = 'self';
          histText = hist.self.s === 'r' ? '✓ 申請歴' : '✓ フォロー歴';
          histTitle = (hist.self.s === 'r'
            ? '過去にフォロー申請済み（不承認または取消済み）'
            : '過去にフォロー済み（現在は未フォロー）') +
            (selfDate ? ': ' + selfDate : '');
          historyAttr = 'self';
        } else if (hist.other) {
          histKind = 'other';
          histText = '✓ 他垢歴';
          histTitle = '別アカウントでフォロー済み: ' + otherAccs + (otherDate ? ' (' + otherDate + ')' : '');
          historyAttr = 'other';
        }
      } else {
        if (hist.other) {
          histKind = 'other-active';
          histText = '他垢済';
          histTitle = '別アカウントでもフォロー済み: ' + otherAccs + (otherDate ? ' (' + otherDate + ')' : '');
          historyAttr = 'other-active';
        } else if (hist.self) {
          historyAttr = 'self-active';
        }
      }
    }

    var statsText = '';
    var statsTitle = '';
    var isFollowingHeavy = false;

    if (hasUsableStats(entry)) {
      var hasFollowing = typeof entry.following === 'number';
      var hasFollowers = typeof entry.followers === 'number';
      isFollowingHeavy = hasFollowing && hasFollowers && entry.following > entry.followers;

      var titleParts = [];
      if (entry.isPrivate === true) {
        titleParts.push('非公開アカウント');
      }
      if (hasFollowing) {
        titleParts.push('フォロー中: ' + entry.following.toLocaleString('ja-JP') + '人');
      }
      if (hasFollowers) {
        titleParts.push('フォロワー: ' + entry.followers.toLocaleString('ja-JP') + '人');
      }
      if (isFollowingHeavy) {
        titleParts.push('★ フォロー中の方がフォロワーより多いユーザー');
      }
      var compactBody = '';
      if (hasFollowing && hasFollowers) {
        compactBody = 'F' + formatCompactCount(entry.following) + '/FW' + formatCompactCount(entry.followers);
      } else if (hasFollowing) {
        compactBody = 'F' + formatCompactCount(entry.following);
      } else if (hasFollowers) {
        compactBody = 'FW' + formatCompactCount(entry.followers);
      }
      if (compactBody) {
        var lockPrefix = entry.isPrivate === true ? '🔒' : '';
        var heavyPrefix = isFollowingHeavy ? '▲' : '';
        statsText = heavyPrefix + lockPrefix + compactBody;
        statsTitle = titleParts.join(' / ');
      }
    }

    if (!relText && !histText && !statsText && !historyAttr) return null;
    return {
      relKind: relKind,
      relText: relText,
      relTitle: relTitle,
      histKind: histKind,
      histText: histText,
      histTitle: histTitle,
      historyAttr: historyAttr,
      statsText: statsText,
      statsTitle: statsTitle,
      isFollowingHeavy: isFollowingHeavy
    };
  }

  function findChildWrapByUser(container, handle) {
    var wraps = container.querySelectorAll('.omni-ff-wrap');
    for (var i = 0; i < wraps.length; i++) {
      if (wraps[i].getAttribute('data-omni-ff-user') === handle) return wraps[i];
    }
    return null;
  }

  function toBadgeHttpUrl(raw) {
    if (!raw || typeof raw !== 'string') return null;
    var trimmed = raw.trim();
    if (!trimmed || trimmed === '#' || /^(?:javascript|mailto|tel|data|blob):/i.test(trimmed)) return null;
    try {
      var parsed = new URL(trimmed, location.href);
      if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null;
      return parsed.href;
    } catch (_) {
      return null;
    }
  }

  function buildProfileUrlForHandle(handle) {
    if (!handle || !isValidHandle(handle)) return null;
    var path = '';
    if (platform === 'instagram') path = '/' + handle + '/';
    else if (platform === 'threads' || platform === 'tiktok' || platform === 'mixi2' ||
             platform === 'mastodon' || platform === 'misskey') path = '/@' + handle;
    else if (platform === 'bluesky') path = '/profile/' + handle;
    else if (platform === 'pixiv') path = /^\d+$/.test(handle) ? '/users/' + handle : '';
    else if (platform === 'reddit') path = '/user/' + handle + '/';
    else if (platform === 'linkedin') path = '/in/' + handle + '/';
    else if (platform === 'facebook') path = /^\d+$/.test(handle) ? '/profile.php?id=' + handle : '/' + handle;
    else if (platform === 'x') path = '/' + handle;
    if (!path) return null;
    return toBadgeHttpUrl(path);
  }

  // バッジ近傍のリンクから対象ユーザーのプロフィール URL を解決する（見つからない場合はプラットフォーム規則で組み立て）
  function resolveBadgeProfileUrl(wrap, handle) {
    try {
      var prev = wrap.previousElementSibling;
      if (prev && prev.tagName === 'A' && extractHandleFromLink(prev) === handle) {
        var pu = toBadgeHttpUrl(prev.getAttribute('href'));
        if (pu) return pu;
      }
      var scope = wrap.closest('[data-omni-ff-row]') || wrap.parentElement;
      for (var hop = 0; scope && hop < 3; hop++) {
        var links = scope.querySelectorAll('a[href]');
        for (var i = 0; i < links.length && i < 40; i++) {
          if (extractHandleFromLink(links[i]) !== handle) continue;
          var u = toBadgeHttpUrl(links[i].getAttribute('href'));
          if (u) return u;
        }
        scope = scope.parentElement;
      }
    } catch (_) {}
    return buildProfileUrlForHandle(handle);
  }

  function postOpenNewTabBackground(url) {
    try {
      var poster = __omniPostMessage || (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function' ? window.chrome.webview.postMessage.bind(window.chrome.webview) : null);
      if (poster) {
        poster(JSON.stringify({ token: __OMNI_TOKEN__, type: 'omnisns:open-new-tab', url: url, activate: false }));
        return true;
      }
    } catch (_) {}
    return false;
  }

  var lastBadgeOpenAt = 0;

  // 人数ピルのクリック: 人数表示中はバックグラウンドの新規タブで開く、取得中/再取得表示中は優先再取得
  function bindStatBadgeClick(statEl, wrap, handle) {
    statEl.addEventListener('click', function(ev) {
      var state = statEl.getAttribute('data-omni-ff-state') || '';
      if (state === 'banner') return;
      ev.preventDefault();
      ev.stopPropagation();
      if (typeof ev.stopImmediatePropagation === 'function') ev.stopImmediatePropagation();
      if (ev.isTrusted === false) return;
      if (state === 'stats') {
        var now = Date.now();
        if (now - lastBadgeOpenAt < 700) return;
        var url = resolveBadgeProfileUrl(wrap, handle);
        if (url && postOpenNewTabBackground(url)) {
          lastBadgeOpenAt = now;
          statEl.classList.remove('is-opening');
          void statEl.offsetWidth;
          statEl.classList.add('is-opening');
          setTimeout(function() { statEl.classList.remove('is-opening'); }, 420);
          return;
        }
      }
      enqueueFetch(handle, true, true);
      scheduleRenderBadges();
    });
  }

  function renderWrapContents(wrap, display, handle, isRow) {
    // 関係ピル更新
    var relEl = wrap.querySelector('.omni-ff-rel');
    if (display && display.relText) {
      if (!relEl) {
        relEl = document.createElement('span');
        wrap.insertBefore(relEl, wrap.firstChild);
      }
      var relCls = 'omni-ff-rel is-' + display.relKind;
      if (relEl.className !== relCls) relEl.className = relCls;
      if (relEl.textContent !== display.relText) relEl.textContent = display.relText;
      if (relEl.title !== display.relTitle) relEl.title = display.relTitle;
    } else if (relEl) {
      relEl.remove();
    }

    // フォロー履歴ピル更新（鍵垢不承認・過去フォロー・別アカウントフォロー済み）
    var histEl = wrap.querySelector('.omni-ff-hist');
    if (display && display.histText) {
      if (!histEl) {
        histEl = document.createElement('span');
        var statRef = wrap.querySelector('.omni-ff-badge');
        if (statRef) wrap.insertBefore(histEl, statRef);
        else wrap.appendChild(histEl);
      }
      var histCls = 'omni-ff-hist is-' + display.histKind;
      if (histEl.className !== histCls) histEl.className = histCls;
      if (histEl.textContent !== display.histText) histEl.textContent = display.histText;
      if (histEl.title !== display.histTitle) histEl.title = display.histTitle;
    } else if (histEl) {
      histEl.remove();
    }

    // 人数ピル更新
    var statEl = wrap.querySelector('.omni-ff-badge');
    var isBanner = wrap.classList.contains('is-profile-banner');
    if (display && display.statsText) {
      if (!statEl) {
        statEl = document.createElement('span');
        bindStatBadgeClick(statEl, wrap, handle);
        wrap.appendChild(statEl);
      }
      var statCls = 'omni-ff-badge' + (display.isFollowingHeavy ? ' is-following-heavy' : '') +
        (isBanner ? ' is-heavy-icon' : ' is-link');
      if (statEl.className !== statCls && statEl.className !== statCls + ' is-opening') statEl.className = statCls;
      var nextState = isBanner ? 'banner' : 'stats';
      if (statEl.getAttribute('data-omni-ff-state') !== nextState) statEl.setAttribute('data-omni-ff-state', nextState);
      if (statEl.textContent !== display.statsText) statEl.textContent = display.statsText;
      var tip = isBanner ? display.statsTitle : display.statsTitle + '（クリックで裏タブに開く）';
      if (statEl.title !== tip) statEl.title = tip;
      var aria = isBanner && display.isFollowingHeavy ? 'フォロー多め' : tip;
      if (statEl.getAttribute('aria-label') !== aria) statEl.setAttribute('aria-label', aria);
      if (!isBanner && statEl.getAttribute('role') !== 'link') statEl.setAttribute('role', 'link');
    } else if (isRow && canActiveFetchPlatform()) {
      if (!statEl) {
        statEl = document.createElement('span');
        bindStatBadgeClick(statEl, wrap, handle);
        wrap.appendChild(statEl);
      }
      if (statEl.getAttribute('data-omni-ff-state') !== 'pending') statEl.setAttribute('data-omni-ff-state', 'pending');
      if (statEl.hasAttribute('role')) statEl.removeAttribute('role');
      if (inFlight[handle] || queuedSet[handle]) {
        statEl.className = 'omni-ff-badge is-pending';
        if (statEl.textContent !== '取得中…') statEl.textContent = '取得中…';
        statEl.title = 'フォロー数・フォロワー数を取得中';
      } else if (failedMap[handle] || Date.now() < backoffUntil) {
        statEl.className = 'omni-ff-badge is-retry';
        if (statEl.textContent !== '再取得↻') statEl.textContent = '再取得↻';
        statEl.title = 'クリックしてフォロー数・フォロワー数を取得';
      } else {
        statEl.className = 'omni-ff-badge is-pending';
        if (statEl.textContent !== '取得中…') statEl.textContent = '取得中…';
        statEl.title = 'クリックして優先取得';
      }
    } else if (statEl) {
      statEl.remove();
    }
  }

  var NON_USER_TEXT_RE = /^(?:フォロー|フォロー中|フォローする|フォローバック|フォロワー|相互フォロー|友達|投稿|返信|いいね|もっと見る|すべて見る|メッセージ|削除|リクエスト済|リクエスト中|承認待ち|follow|follow\s+back|following|followers|friends|mutual|posts|replies|likes|more|message|remove|requested|\d+(?:秒|分|時間|日|週間|[smhdw])?)$/i;
  var FOLLOW_LIST_BTN_RE = /^(?:[+＋]\s*)?(?:フォロー|フォローする|フォローバック|フォローバックする|フォローを返す|フォロー中|フォロー済|フォロー済み|相互フォロー|友達|リクエスト済|リクエスト中|承認待ち|follow|follow\s+back|following|friends|mutual|requested|connected|connect|つながり申請)$/i;
  var BTN_IS_MUTUAL_RE = /^(?:相互フォロー|相互|友達|friends|mutual|mutual\s+follow|connected|つながり済み)$/i;
  var BTN_IS_FOLLOW_BACK_RE = /^(?:[+＋]\s*)?(?:フォローバック|フォローバックする|フォローを返す|follow\s+back)$/i;
  var BTN_IS_FOLLOWING_RE = /^(?:フォロー中|フォロー済|フォロー済み|following)$/i;
  var BTN_IS_REQUESTED_RE = /^(?:リクエスト済|リクエスト済み|リクエスト中|承認待ち|申請済|申請済み|申請中|requested|pending)$/i;
  var BTN_IS_UNFOLLOWED_RE = /^(?:[+＋]\s*)?(?:フォロー|フォローする|follow)$/i;
  var FOLLOWS_YOU_BADGE_RE = /^(?:フォローされています|あなたをフォローしています|follows\s+you|相互フォロー(?:中)?|友達|friends)$/i;
  var FOLLOWS_YOU_TEXT_RE = /(?:フォローされています|あなたをフォローしています|follows\s+you)/i;

  function isInViewport(el) {
    try {
      var r = el.getBoundingClientRect();
      if (r.width < 1 || r.height < 1) return false;
      var vh = window.innerHeight || 900;
      return r.bottom >= -180 && r.top <= vh + 260;
    } catch (_) {
      return false;
    }
  }

  function isBadgeTargetLink(a, handle) {
    try {
      if (a.closest('nav, [role="navigation"]')) return false;
      var txt = stripInvisibleChars(a.innerText || a.textContent || '').replace(/\s+/g, ' ').trim();
      var maxLen = platform === 'bluesky' ? 96 : 48;
      if (!txt || txt.length > maxLen) return false;
      if (NON_USER_TEXT_RE.test(txt)) return false;
      var curH = getCurrentProfileHandleFromUrl();
      if (curH === handle && a.closest('header')) return false;
      return true;
    } catch (_) {
      return false;
    }
  }

  function extractHandleFromRow(row) {
    try {
      var links = row.querySelectorAll('a[href]');
      for (var i = 0; i < links.length; i++) {
        var h = extractHandleFromLink(links[i]);
        if (h) return h;
      }
      var imgs = row.querySelectorAll('img[alt]');
      for (var j = 0; j < imgs.length; j++) {
        var alt = stripInvisibleChars(imgs[j].getAttribute('alt') || '').trim();
        var am = /^@?([a-z0-9._-]{1,64})(?:のプロフィール写真|'s profile picture)/i.exec(alt);
        if (am) {
          var ah = normalizeHandle(am[1]);
          if (ah) return ah;
        }
      }
      var spans = row.querySelectorAll('span, div');
      for (var k = 0; k < spans.length && k < 50; k++) {
        var s = spans[k];
        if (s.children && s.children.length > 0) continue;
        if (s.closest('button, [role="button"], .omni-ff-wrap')) continue;
        var t = stripInvisibleChars(s.textContent || '').trim();
        if (!t || t.length > 80 || /\s/.test(t) || NON_USER_TEXT_RE.test(t)) continue;
        var nh = normalizeHandle(t);
        if (nh && (userIdMap[nh] || t[0] === '@' || /[._0-9]/.test(nh) || /^[a-z][a-z0-9._]{2,30}$/.test(nh))) {
          return nh;
        }
      }
    } catch (_) {}
    return '';
  }

  function findRowTextColumn(row, btn, handle) {
    try {
      var anchor = null;
      var fallbackLink = null;
      var links = row.querySelectorAll('a[href]');
      for (var i = 0; i < links.length; i++) {
        if (extractHandleFromLink(links[i]) === handle) {
          if (!links[i].querySelector('img, video, canvas')) {
            anchor = links[i];
            break;
          }
          if (!fallbackLink && stripInvisibleChars(links[i].textContent || '').trim()) {
            fallbackLink = links[i];
          }
        }
      }
      if (!anchor) {
        var aliasH = idToHandleMap[handle] || '';
        var leaves = row.querySelectorAll('span, div');
        for (var j = 0; j < leaves.length && j < 50; j++) {
          var el = leaves[j];
          if (el.children && el.children.length > 0) continue;
          if (el.closest('button, [role="button"], .omni-ff-wrap')) continue;
          var txt = stripInvisibleChars(el.textContent || '').trim().replace(/^@+/, '').toLowerCase();
          if (txt && (txt === handle || (aliasH && txt === aliasH))) {
            anchor = el;
            break;
          }
        }
      }
      if (!anchor && fallbackLink) {
        anchor = fallbackLink;
      }
      if (!anchor) return null;
      var cur = anchor;
      var best = anchor.parentElement && anchor.parentElement !== row ? anchor.parentElement : anchor;
      var anchorHasImg = !!anchor.querySelector('img[width], canvas');
      var maxColH = platform === 'bluesky' ? 340 : 180;
      for (var step = 0; step < 6 && cur && cur !== row; step++) {
        var p = cur.parentElement;
        if (!p || p === row) break;
        if (btn && p.contains(btn)) break;
        if (!anchorHasImg && p.querySelector('img[width], canvas')) break;
        var r = p.getBoundingClientRect();
        if (r.width >= 90 && r.height >= 20 && r.height <= maxColH) {
          best = p;
        }
        cur = p;
      }
      if (btn && best.contains(btn)) {
        best = anchor;
      }
      return best;
    } catch (_) {
      return null;
    }
  }

  function inferRelationFromRowDom(row, btnText, handle, listContext) {
    if (!handle || handle === selfHandle) return;
    var iFollow = null;
    var followsMe = null;
    var outgoingRequest = null;

    if (BTN_IS_MUTUAL_RE.test(btnText)) {
      iFollow = true;
      followsMe = true;
      outgoingRequest = false;
    } else if (BTN_IS_FOLLOW_BACK_RE.test(btnText)) {
      iFollow = false;
      followsMe = true;
      outgoingRequest = false;
    } else if (BTN_IS_FOLLOWING_RE.test(btnText)) {
      iFollow = true;
      outgoingRequest = false;
    } else if (BTN_IS_REQUESTED_RE.test(btnText)) {
      iFollow = false;
      outgoingRequest = true;
    } else if (BTN_IS_UNFOLLOWED_RE.test(btnText)) {
      iFollow = false;
      outgoingRequest = false;
    }

    if (listContext === 'self-followers') {
      followsMe = true;
    } else if (listContext === 'self-following' && iFollow === null) {
      iFollow = true;
    }

    // 行内の「フォローされています / Follows you」表示を検出（自前バッジ除外）
    if (followsMe === null) {
      var nodes = row.querySelectorAll('span, div');
      for (var i = 0; i < nodes.length && i < 30; i++) {
        var n = nodes[i];
        if (n.children && n.children.length > 0) continue;
        if (n.closest('.omni-ff-wrap, button, [role="button"]')) continue;
        var t = (n.textContent || '').trim();
        if (t && t.length <= 28 && FOLLOWS_YOU_BADGE_RE.test(t)) {
          followsMe = true;
          break;
        }
      }
    }

    if (iFollow !== null || followsMe !== null || outgoingRequest !== null) {
      recordRelation(handle, iFollow, followsMe, outgoingRequest);
    }
  }

  // 行要素ごとのテキスト列・バッジのキャッシュ（毎スキャンの祖先 getBoundingClientRect 走査と重複バッジ生成を防ぐ）
  var rowColCache = typeof WeakMap === 'function' ? new WeakMap() : null;
  var rowWrapCache = typeof WeakMap === 'function' ? new WeakMap() : null;

  function getRowTextColumn(row, btn, handle) {
    var cached = rowColCache ? rowColCache.get(row) : null;
    if (cached && cached.h === handle && cached.col.isConnected && row.contains(cached.col)) return cached.col;
    var col = findRowTextColumn(row, btn, handle);
    if (col && rowColCache) {
      try {
        var rr = row.getBoundingClientRect();
        if (rr.width >= 1 && rr.height >= 1) rowColCache.set(row, { h: handle, col: col });
      } catch (_) {}
    }
    return col;
  }

  function applyRowNameHistoryAttr(container, handle, historyAttr) {
    try {
      var prevMarked = container.querySelectorAll('[data-omni-ff-name-hist]');
      var target = null;
      var links = container.querySelectorAll('a[href]');
      for (var i = 0; i < links.length; i++) {
        if (links[i].closest('.omni-ff-wrap, button, [role="button"]')) continue;
        if (extractHandleFromLink(links[i]) === handle && !links[i].querySelector('img, video, canvas')) {
          target = links[i];
          break;
        }
      }
      if (!target) {
        var aliasH = idToHandleMap[handle] || '';
        var leaves = container.querySelectorAll('span, div');
        for (var j = 0; j < leaves.length && j < 32; j++) {
          var el = leaves[j];
          if (el.children && el.children.length > 0) continue;
          if (el.closest('.omni-ff-wrap, button, [role="button"]')) continue;
          var txt = stripInvisibleChars(el.textContent || '').trim().replace(/^@+/, '').toLowerCase();
          if (txt && (txt === handle || (aliasH && txt === aliasH))) {
            target = el;
            break;
          }
        }
      }
      for (var k = 0; k < prevMarked.length; k++) {
        if (!historyAttr || prevMarked[k] !== target) {
          prevMarked[k].removeAttribute('data-omni-ff-name-hist');
        }
      }
      if (historyAttr && target) {
        if (target.getAttribute('data-omni-ff-name-hist') !== historyAttr) {
          target.setAttribute('data-omni-ff-name-hist', historyAttr);
        }
      }
    } catch (_) {}
  }

  function upsertRowBadge(row, container, handle, btn, placements) {
    ensureStyles();
    var entry = getStatsEntry(handle);
    var display = formatBadgeDisplay(entry, handle, true);

    if (display && display.isFollowingHeavy) {
      if (row.getAttribute('data-omni-ff-heavy') !== '1') row.setAttribute('data-omni-ff-heavy', '1');
    } else if (row.hasAttribute('data-omni-ff-heavy')) {
      row.removeAttribute('data-omni-ff-heavy');
    }

    var historyAttr = (display && display.historyAttr) ? display.historyAttr : '';
    if (historyAttr) {
      if (row.getAttribute('data-omni-ff-history') !== historyAttr) {
        row.setAttribute('data-omni-ff-history', historyAttr);
      }
    } else if (row.hasAttribute('data-omni-ff-history')) {
      row.removeAttribute('data-omni-ff-history');
    }
    applyRowNameHistoryAttr(container, handle, historyAttr);

    if (btn) {
      var highlightBtn = historyAttr === 'self' || historyAttr === 'other' || historyAttr === 'both';
      if (highlightBtn) {
        if (btn.getAttribute('data-omni-ff-btn-hist') !== '1') btn.setAttribute('data-omni-ff-btn-hist', '1');
      } else if (btn.hasAttribute('data-omni-ff-btn-hist')) {
        btn.removeAttribute('data-omni-ff-btn-hist');
      }
    }

    if (!display && !canActiveFetchPlatform()) return;

    // 下段へ退避済みのバッジも見つけられるよう、テキスト列ではなく行全体から探す
    var wrap = rowWrapCache ? rowWrapCache.get(row) : null;
    if (!wrap || !wrap.isConnected || wrap.getAttribute('data-omni-ff-user') !== handle || !row.contains(wrap)) {
      wrap = findChildWrapByUser(row, handle);
    }
    if (!wrap) {
      wrap = document.createElement('div');
      wrap.className = 'omni-ff-wrap is-row';
      wrap.setAttribute('data-omni-ff-user', handle);
      try {
        container.appendChild(wrap);
      } catch (_) {
        return;
      }
    }
    if (rowWrapCache) rowWrapCache.set(row, wrap);
    renderWrapContents(wrap, display, handle, true);
    if (placements && btn) {
      var de = document.documentElement;
      var fitKey = (wrap.textContent || '') + '|' + ((de && de.clientWidth) || window.innerWidth || 0);
      if (wrap.getAttribute('data-omni-ff-fit') !== fitKey) {
        placements.push({ row: row, col: container, btn: btn, wrap: wrap, key: fitKey });
      }
    }
  }

  function ffRectsOverlap(a, b) {
    return a.right > b.left + 1 && a.left < b.right - 1 && a.bottom > b.top + 1 && a.top < b.bottom - 1;
  }

  // バッジ（各ピル）がフォローボタンに重なる / テキスト列・行からはみ出しているか
  function ffPillsClash(wrap, colRect, btnRect, rowRect) {
    var kids = wrap.children;
    for (var k = 0; k < kids.length; k++) {
      var kr = kids[k].getBoundingClientRect();
      if (kr.width < 1 || kr.height < 1) continue;
      if (btnRect && ffRectsOverlap(kr, btnRect)) return true;
      if (colRect && kr.right > colRect.right + 2) return true;
      if (rowRect && (kr.right > rowRect.right + 1 || kr.left < rowRect.left - 1)) return true;
    }
    return false;
  }

  // 子要素を末尾に追加した時に新しい行（下段）になる親要素か
  function ffLineBreakMode(el) {
    try {
      var cs = window.getComputedStyle(el);
      var d = cs.display || '';
      if (d.indexOf('grid') >= 0) return 'grid';
      if (d.indexOf('flex') >= 0) return (cs.flexDirection || 'row') === 'column' ? 'column' : '';
      if (d === 'block' || d === 'flow-root' || d === 'list-item' || d === 'inline-block' || d === 'table-cell') return 'block';
    } catch (_) {}
    return '';
  }

  function ffClearRowPad(row) {
    if (row.hasAttribute('data-omni-ff-padrow')) row.removeAttribute('data-omni-ff-padrow');
    if (row.hasAttribute('data-omni-ff-padbase')) row.removeAttribute('data-omni-ff-padbase');
    if (row.hasAttribute('data-omni-ff-posrel')) row.removeAttribute('data-omni-ff-posrel');
    if (row.style && row.style.getPropertyValue('--omni-ff-pad')) row.style.removeProperty('--omni-ff-pad');
  }

  function ffSetWrapPlace(it, pl) {
    var w = it.wrap;
    var row = it.row;
    var mode = pl.mode;
    var below = mode === 'below' || mode === 'overlay';
    var host = mode === 'below' ? pl.target : (mode === 'overlay' ? row : (mode === 'push' ? pl.host : it.col));
    if (host && w.parentElement !== host) host.appendChild(w);
    w.classList.toggle('is-below', below);
    w.classList.toggle('is-overlay', mode === 'overlay');
    w.classList.toggle('is-raised', mode === 'raised');
    w.classList.toggle('is-push', mode === 'push');
    var padL = below && pl.indent > 0 ? pl.indent + 'px' : '';
    if (w.style.paddingLeft !== padL) w.style.paddingLeft = padL;
    var mt = mode === 'push' ? Math.round(pl.push) + 'px' : '';
    if (w.style.marginTop !== mt) w.style.marginTop = mt;
    var wd = mode === 'push' ? Math.round(pl.width) + 'px' : '';
    if (w.style.width !== wd) w.style.width = wd;
    if (mode === 'push') {
      if (w.getAttribute('data-omni-ff-push') !== String(Math.round(pl.push))) w.setAttribute('data-omni-ff-push', String(Math.round(pl.push)));
    } else if (w.hasAttribute('data-omni-ff-push')) {
      w.removeAttribute('data-omni-ff-push');
    }
    if (mode === 'overlay') {
      var base = String(pl.basePad);
      if (row.getAttribute('data-omni-ff-padbase') !== base) row.setAttribute('data-omni-ff-padbase', base);
      // 元の下余白はバッジの下に残し、バッジ分の高さだけ余白を足す
      var bottomPx = Math.max(2, pl.basePad) + 'px';
      if (w.style.bottom !== bottomPx) w.style.bottom = bottomPx;
      if (!row.style.getPropertyValue('--omni-ff-pad')) row.style.setProperty('--omni-ff-pad', (Math.max(2, pl.basePad) + 20) + 'px');
      if (row.getAttribute('data-omni-ff-padrow') !== '1') row.setAttribute('data-omni-ff-padrow', '1');
      if (pl.posRel && row.getAttribute('data-omni-ff-posrel') !== '1') row.setAttribute('data-omni-ff-posrel', '1');
    } else {
      if (w.style.bottom) w.style.bottom = '';
      ffClearRowPad(row);
    }
    if (w.getAttribute('data-omni-ff-place') !== mode) w.setAttribute('data-omni-ff-place', mode);
  }

  function ffPillMetrics(wrap) {
    var m = { total: 0, maxW: 0, maxH: 0, top: Infinity };
    var kids = wrap.children;
    for (var k = 0; k < kids.length; k++) {
      var kr = kids[k].getBoundingClientRect();
      if (kr.width < 1 || kr.height < 1) continue;
      m.total += kr.width + 3;
      if (kr.width > m.maxW) m.maxW = kr.width;
      if (kr.height > m.maxH) m.maxH = kr.height;
      if (kr.top < m.top) m.top = kr.top;
    }
    return m;
  }

  // テキスト列が細くボタンと重なる行（PC版レイアウトを狭い画面で表示した時など）:
  // バッジをテキストブロックの末尾に置いて行の右端まで横幅を広げ、ボタンの下端より下へずらす。
  // 縦中央揃えのボタンは列が伸びた分だけ下がるため、ユーザー名 → ボタン → バッジ の順に重ならず並ぶ。
  // ずらし量は書き込み後の実測で決める（applyRowBadgePlacements の検証段階）。
  function ffPushHost(it) {
    var best = it.col;
    var el = it.col.parentElement;
    for (var d = 0; el && el !== it.row && d < 6 && !el.contains(it.btn); d++) {
      var lm = ffLineBreakMode(el);
      if (lm === 'block' || lm === 'column') best = el;
      el = el.parentElement;
    }
    return best;
  }

  function ffPushPlan(it, cr, br, rr, curPush) {
    if (!br || br.left <= cr.left + 1) return null;
    var host = ffPushHost(it);
    var hr = host === it.col ? cr : host.getBoundingClientRect();
    var width = Math.floor(rr.right - hr.left - 2);
    var pm = ffPillMetrics(it.wrap);
    if (!pm.maxW || pm.maxW + 2 > width) return null;
    // テキストブロック〜行の間に、はみ出したバッジを切り取る要素があれば使えない
    var el = host;
    for (var d = 0; el && el !== it.row && d < 8; d++) {
      var cs = window.getComputedStyle(el);
      if (cs.overflowX !== 'visible' || cs.overflowY !== 'visible') return null;
      el = el.parentElement;
    }
    return { it: it, mode: 'push', host: host, push: Math.max(0, curPush), width: width };
  }

  // 行全体が横並びの場合: 行の下側に余白を確保してそこへバッジを表示する（サイト側要素の配置は変えない）
  function ffOverlayPlan(it, cr, rr) {
    var rcs = window.getComputedStyle(it.row);
    var bl = parseFloat(rcs.borderLeftWidth) || 0;
    var indent = Math.round(cr.left - (rr.left + bl));
    if (indent < 0 || indent > rr.width * 0.5) indent = 0;
    var padAttr = it.row.getAttribute('data-omni-ff-padbase');
    var basePad = padAttr !== null ? (parseFloat(padAttr) || 0) : (parseFloat(rcs.paddingBottom) || 0);
    return {
      it: it,
      mode: 'overlay',
      indent: indent,
      basePad: Math.max(0, Math.round(basePad)),
      posRel: it.row.getAttribute('data-omni-ff-posrel') === '1' || rcs.position === 'static'
    };
  }

  // 下段に新しい行を作れる要素（ブロック / 縦並び flex / grid）をテキスト列とボタンの共通祖先から行要素まで探す
  function ffBelowOrOverlayPlan(it, cr, rr) {
    var target = null;
    var anc = it.col.parentElement;
    while (anc && anc !== it.row && !anc.contains(it.btn)) anc = anc.parentElement;
    for (var depth = 0; anc && depth < 6; depth++) {
      if (ffLineBreakMode(anc)) { target = anc; break; }
      if (anc === it.row) break;
      anc = anc.parentElement;
    }
    if (!target) return ffOverlayPlan(it, cr, rr);
    var tr = target.getBoundingClientRect();
    var tcs = window.getComputedStyle(target);
    var innerLeft = tr.left + (parseFloat(tcs.borderLeftWidth) || 0) + (parseFloat(tcs.paddingLeft) || 0);
    var indent = Math.round(cr.left - innerLeft);
    if (indent < 0 || indent > tr.width * 0.5) indent = 0;
    return { it: it, mode: 'below', target: target, indent: indent };
  }

  // 行バッジがフォローボタンに隠れないよう配置を決める。
  // 優先順: そのまま → ボタンの下へずらす → 行内の下段 → 行下の余白 → ボタンより前面（最終手段）
  // 読み取り → 書き込み → 検証 の順にまとめて処理し、強制レイアウトを最小限にする。
  function applyRowBadgePlacements(items) {
    if (!items || !items.length) return;
    var vh = window.innerHeight || 900;
    var plans = [];
    for (var i = 0; i < items.length; i++) {
      var it = items[i];
      try {
        if (!it.wrap.isConnected || !it.col.isConnected || !it.row.contains(it.wrap)) continue;
        var rr = it.row.getBoundingClientRect();
        // 画面外の行は表示されてから判定する（判定済みキーを付けずに次回スキャンへ回す）
        if (rr.width < 1 || rr.height < 1 || rr.bottom < -180 || rr.top > vh + 260) continue;
        var place = it.wrap.getAttribute('data-omni-ff-place') || 'inline';
        var cr = it.col.getBoundingClientRect();
        var br = it.btn.isConnected ? it.btn.getBoundingClientRect() : null;
        if (br && (br.width < 1 || br.height < 1)) br = null;
        var fits;
        if (place === 'inline') {
          fits = !ffPillsClash(it.wrap, cr, br, rr);
        } else {
          // 退避中: テキスト列にボタンと重ならず収まる幅が戻った時だけ通常表示へ戻す（ちらつき防止の余白付き）
          var maxPill = ffPillMetrics(it.wrap).maxW;
          var avail = cr.width;
          if (br && br.left > cr.left && br.top < cr.bottom && br.bottom > cr.top) avail = Math.min(avail, br.left - cr.left);
          fits = maxPill > 0 && maxPill + 12 <= avail;
        }
        var plan = null;
        if (fits) {
          plan = { it: it, mode: place === 'inline' ? 'keep' : 'inline' };
        } else {
          var inCol = place === 'inline' || place === 'push' || place === 'raised';
          if (inCol && it.row.getAttribute('data-omni-ff-nopush') !== '1') {
            plan = ffPushPlan(it, cr, br, rr, place === 'push' ? (parseFloat(it.wrap.getAttribute('data-omni-ff-push')) || 0) : 0);
          }
          if (!plan) {
            if (it.row.getAttribute('data-omni-ff-nooverlay') === '1') plan = { it: it, mode: 'raised' };
            else if (it.row.getAttribute('data-omni-ff-nobelow') === '1') plan = ffOverlayPlan(it, cr, rr);
            else plan = ffBelowOrOverlayPlan(it, cr, rr);
          }
        }
        plan.colLeft = cr.left;
        plan.btnLeft = br ? br.left : null;
        plans.push(plan);
      } catch (_) {}
    }

    var verify = [];
    var done = [];
    for (var p = 0; p < plans.length; p++) {
      var pl = plans[p];
      try {
        if (pl.mode !== 'keep') ffSetWrapPlace(pl.it, pl);
        if (pl.mode === 'below' || pl.mode === 'overlay' || pl.mode === 'push') verify.push(pl);
        else done.push(pl.it);
      } catch (_) {}
    }
    if (!verify.length && !done.length) return;

    // 検証: 配置後もボタンと重なる / 既存要素が横にずれた場合は次の手段へ
    var failedPush = [];
    var failedBelow = [];
    var failedOverlay = [];
    var padFix = [];
    var pushPending = [];
    for (var v = 0; v < verify.length; v++) {
      var vp = verify[v];
      try {
        var rr2 = vp.it.row.getBoundingClientRect();
        var br2 = vp.it.btn.isConnected ? vp.it.btn.getBoundingClientRect() : null;
        if (br2 && (br2.width < 1 || br2.height < 1)) br2 = null;
        if (vp.mode === 'push') {
          pushPending.push(vp);
          continue;
        }
        var cr2 = vp.it.col.getBoundingClientRect();
        var shifted = Math.abs(cr2.left - vp.colLeft) > 3 ||
          (!!br2 && vp.btnLeft !== null && Math.abs(br2.left - vp.btnLeft) > 3);
        if (vp.mode === 'below') {
          if (shifted || ffPillsClash(vp.it.wrap, null, br2, rr2)) failedBelow.push(vp.it);
          else done.push(vp.it);
        } else if (shifted) {
          failedOverlay.push(vp.it);
        } else {
          // 余白の高さをバッジの実際の高さ（折り返し含む）に合わせる
          var wh = vp.it.wrap.getBoundingClientRect().height;
          padFix.push({ row: vp.it.row, pad: Math.max(2, vp.basePad) + Math.ceil(wh) + 3 });
          done.push(vp.it);
        }
      } catch (_) {}
    }
    for (var q = 0; q < padFix.length; q++) {
      try {
        var padVal = padFix[q].pad + 'px';
        if (padFix[q].row.style.getPropertyValue('--omni-ff-pad') !== padVal) padFix[q].row.style.setProperty('--omni-ff-pad', padVal);
      } catch (_) {}
    }
    // ボタン下へのずらし量: 1 回目は重なり量を実測して決め（縦中央揃えなら 2 倍ずらす必要がある）、2 回目で確認する。
    // ずらし過ぎ（ボタンが縦中央揃えでない場合など）は余白を詰める。
    for (var round = 0; round < 2 && pushPending.length; round++) {
      var nextPending = [];
      var pushWrites = [];
      for (var x = 0; x < pushPending.length; x++) {
        var pp = pushPending[x];
        try {
          var brP = pp.it.btn.isConnected ? pp.it.btn.getBoundingClientRect() : null;
          if (brP && (brP.width < 1 || brP.height < 1)) brP = null;
          if (ffPillsClash(pp.it.wrap, null, null, pp.it.row.getBoundingClientRect())) {
            failedPush.push(pp.it);
            continue;
          }
          var pmP = ffPillMetrics(pp.it.wrap);
          if (brP && ffPillsClash(pp.it.wrap, null, brP, null)) {
            var nextPush = pp.push + 2 * Math.ceil(brP.bottom - pmP.top + 4);
            if (round > 0 || nextPush > 160) {
              failedPush.push(pp.it);
            } else {
              pp.push = nextPush;
              pushWrites.push(pp);
              nextPending.push(pp);
            }
            continue;
          }
          var gapP = brP ? pmP.top - brP.bottom : 0;
          if (brP && gapP > 12 && pp.push > 0) {
            pp.push = Math.max(0, Math.round(pp.push - (gapP - 6)));
            pushWrites.push(pp);
          }
          done.push(pp.it);
        } catch (_) {}
      }
      for (var y = 0; y < pushWrites.length; y++) {
        try {
          var pw = pushWrites[y].it.wrap;
          var pv = Math.round(pushWrites[y].push);
          pw.style.marginTop = pv + 'px';
          pw.setAttribute('data-omni-ff-push', String(pv));
        } catch (_) {}
      }
      pushPending = nextPending;
    }
    // 置けなかった行は前面表示で暫定表示し、次回スキャンで次の手段を試す（判定済みキーは付けない）
    for (var a = 0; a < failedPush.length; a++) {
      try {
        failedPush[a].row.setAttribute('data-omni-ff-nopush', '1');
        ffSetWrapPlace(failedPush[a], { mode: 'raised' });
      } catch (_) {}
    }
    for (var b = 0; b < failedBelow.length; b++) {
      try {
        failedBelow[b].row.setAttribute('data-omni-ff-nobelow', '1');
        ffSetWrapPlace(failedBelow[b], { mode: 'raised' });
      } catch (_) {}
    }
    for (var f = 0; f < failedOverlay.length; f++) {
      try {
        failedOverlay[f].row.setAttribute('data-omni-ff-nooverlay', '1');
        ffSetWrapPlace(failedOverlay[f], { mode: 'raised' });
        done.push(failedOverlay[f]);
      } catch (_) {}
    }
    for (var s = 0; s < done.length; s++) {
      try {
        if (done[s].wrap.getAttribute('data-omni-ff-fit') !== done[s].key) done[s].wrap.setAttribute('data-omni-ff-fit', done[s].key);
      } catch (_) {}
    }
  }

  function clearStaleRowWraps(row, keepHandle) {
    try {
      var wraps = row.querySelectorAll('.omni-ff-wrap');
      for (var i = 0; i < wraps.length; i++) {
        if (wraps[i].getAttribute('data-omni-ff-user') !== keepHandle) {
          wraps[i].remove();
        }
      }
    } catch (_) {}
  }

  function scanFollowListRows(rootScope) {
    var listContext = detectSelfListPageContext();
    var scope = rootScope || document;
    var placements = [];
    var processedRows = typeof Set === 'function' ? new Set() : null;
    var afActive = isAccountFilterActive();
    var afNeedsStats = afActive && (accountFilterConfig.minFollowing !== null ||
      accountFilterConfig.maxFollowing !== null ||
      accountFilterConfig.minFollowers !== null ||
      accountFilterConfig.maxFollowers !== null);
    try {
      var btns = scope.querySelectorAll('button, [role="button"]');
      var maxBtns = rootScope ? 2500 : 2500;
      for (var i = 0; i < btns.length && i < maxBtns; i++) {
        var btn = btns[i];
        if (btn.closest('nav, [role="navigation"], .omni-ff-wrap')) continue;
        var bTxt = stripInvisibleChars(btn.textContent || '').replace(/\s+/g, ' ').trim();
        if (!bTxt || bTxt.length > 22 || !FOLLOW_LIST_BTN_RE.test(bTxt)) continue;

        // すでに特定済みの行は React 仮想リストの DOM 再利用がないかだけ検証して高速更新
        var row = btn.closest('[data-omni-ff-row]');
        var handle = row ? (row.getAttribute('data-omni-ff-row') || '') : '';
        if (row && handle) {
          var freshH = extractHandleFromRow(row);
          if (freshH && freshH !== handle) {
            handle = freshH;
            row.setAttribute('data-omni-ff-row', handle);
            clearStaleRowWraps(row, handle);
            if (rowColCache) rowColCache.delete(row);
            if (rowWrapCache) rowWrapCache.delete(row);
          }
        }
        if (!row || !handle) {
          row = null;
          var cur = btn.parentElement;
          var maxRowH = platform === 'bluesky' ? 440 : 280;
          for (var depth = 0; depth < 10 && cur && cur !== document.body; depth++) {
            var rect = cur.getBoundingClientRect();
            if (rect.height >= 36 && rect.height <= maxRowH && rect.width >= 180) {
              var followBtnCount = 0;
              var subBtns = cur.querySelectorAll('button, [role="button"]');
              for (var sb = 0; sb < subBtns.length; sb++) {
                var st = stripInvisibleChars(subBtns[sb].textContent || '').replace(/\s+/g, ' ').trim();
                if (st && st.length <= 22 && FOLLOW_LIST_BTN_RE.test(st)) followBtnCount++;
              }
              if (followBtnCount === 1) {
                var hCand = extractHandleFromRow(cur);
                if (hCand) {
                  row = cur;
                  handle = hCand;
                  var curTid = (cur.getAttribute('data-testid') || '').toLowerCase();
                  if (platform === 'bluesky' && curTid.indexOf('profilecard') >= 0) {
                    break;
                  }
                  break;
                }
              }
            }
            cur = cur.parentElement;
          }
          if (!row || !handle) continue;
          row.setAttribute('data-omni-ff-row', handle);
        }

        if (processedRows) processedRows.add(row);
        var col = getRowTextColumn(row, btn, handle);
        if (!col) continue;

        inferRelationFromRowDom(row, bTxt, handle, listContext);

        var ent = getStatsEntry(handle);
        var needStats = !hasUsableStats(ent);
        var needRel = handle !== selfHandle && (!ent || ent.followsMe === null) && (!!userIdMap[handle] || (platform === 'bluesky' && handle.indexOf('did:') === 0));
        if ((needStats || needRel) && (afNeedsStats || isInViewport(row))) {
          if (needStats) {
            enqueueFetch(handle, false, false);
          } else if (needRel) {
            scheduleRelBatch(160);
          }
        }
        upsertRowBadge(row, col, handle, btn, placements);
      }

      // Bluesky: フォローボタンが無い ProfileCard 行（自分自身・ミュート・特殊カード等）も確実に拾う
      if (platform === 'bluesky') {
        var cards = scope.querySelectorAll('[data-testid*="profileCard"], [data-testid*="ProfileCard"]');
        for (var ci = 0; ci < cards.length && ci < 2000; ci++) {
          var card = cards[ci];
          if (processedRows && processedRows.has(card)) continue;
          if (card.closest('nav, [role="navigation"], header, .omni-ff-wrap')) continue;
          if (card.querySelector('[data-omni-ff-row]')) continue;
          var ch = extractHandleFromRow(card);
          if (!ch) continue;
          var prevCh = card.getAttribute('data-omni-ff-row') || '';
          if (prevCh && prevCh !== ch) {
            clearStaleRowWraps(card, ch);
            if (rowColCache) rowColCache.delete(card);
            if (rowWrapCache) rowWrapCache.delete(card);
          }
          card.setAttribute('data-omni-ff-row', ch);
          var cBtn = null;
          var cBtns = card.querySelectorAll('button, [role="button"]');
          for (var cbi = 0; cbi < cBtns.length; cbi++) {
            var cbt = stripInvisibleChars(cBtns[cbi].textContent || '').replace(/\s+/g, ' ').trim();
            if (cbt && cbt.length <= 22 && FOLLOW_LIST_BTN_RE.test(cbt)) {
              cBtn = cBtns[cbi];
              break;
            }
          }
          var cCol = getRowTextColumn(card, cBtn, ch);
          if (!cCol) continue;
          var cEnt = getStatsEntry(ch);
          var cNeedStats = !hasUsableStats(cEnt);
          var cNeedRel = ch !== selfHandle && (!cEnt || cEnt.followsMe === null) && (!!userIdMap[ch] || ch.indexOf('did:') === 0);
          if ((cNeedStats || cNeedRel) && (afNeedsStats || isInViewport(card))) {
            if (cNeedStats) enqueueFetch(ch, false, false);
            else if (cNeedRel) scheduleRelBatch(160);
          }
          upsertRowBadge(card, cCol, ch, cBtn, placements);
        }
      }
    } catch (_) {}
    try {
      applyRowBadgePlacements(placements);
    } catch (_) {}
  }

  // 現在開いているプロフィールページのDOMから人数＆相互状態を読み取り、ヘッダーにインライン表示する（全SNS対応）
  function scanCurrentProfilePage() {
    try {
      var pathname = (window.location && window.location.pathname) || '';
      // フォロー・フォロワー一覧やいいね一覧などのサブページでは一覧カードの数字を誤ってプロフィール主へ記録しない
      if (/\/(?:followers|following|follows|known-followers|liked-by|reposted-by|quotes|mutuals|friends)(?:\/|$)/i.test(pathname)) {
        return;
      }
      var curHandle = getCurrentProfileHandleFromUrl();
      if (!curHandle) return;
      var root = document.querySelector('main, header, [role="main"]') || document.body;
      if (!root) return;

      var headerScope = root.querySelector('header') || root;
      var textSample = (headerScope.innerText || '').slice(0, 2500);
      var followers = null;
      var following = null;
      var iFollow = null;
      var followsMe = null;
      var outgoingRequest = null;
      var profileFollowBtn = null;

      // 日本語・英語・中国語・韓国語の人数パターン抽出
      var mFlwng = /([0-9.,]+\s*[KMB万千億]?)\s*(?:フォロー中|フォロー(?!ワー)|Following|Follows|关注|팔로잉)/i.exec(textSample) ||
                   /(?:フォロー中|Following|关注|팔로잉)\s*[:：]?\s*([0-9.,]+\s*[KMB万千億]?)/i.exec(textSample);
      if (mFlwng) following = parseHumanNumber(mFlwng[1]);

      var mFlwrs = /([0-9.,]+\s*[KMB万千億]?)\s*(?:フォロワー|Followers|粉丝|팔로워)/i.exec(textSample) ||
                   /(?:フォロワー|Followers|粉丝|팔로워)\s*[:：]?\s*([0-9.,]+\s*[KMB万千億]?)/i.exec(textSample);
      if (mFlwrs) followers = parseHumanNumber(mFlwrs[1]);

      if (curHandle !== selfHandle) {
        if (FOLLOWS_YOU_TEXT_RE.test(textSample)) {
          followsMe = true;
        }
        var headerBtns = headerScope.querySelectorAll('button, [role="button"]');
        for (var i = 0; i < headerBtns.length && i < 30; i++) {
          var bt = stripInvisibleChars(headerBtns[i].textContent || '').replace(/\s+/g, ' ').trim();
          if (!bt || bt.length > 22) continue;
          if (BTN_IS_MUTUAL_RE.test(bt)) { iFollow = true; followsMe = true; outgoingRequest = false; profileFollowBtn = headerBtns[i]; break; }
          if (BTN_IS_FOLLOW_BACK_RE.test(bt)) { iFollow = false; followsMe = true; outgoingRequest = false; profileFollowBtn = headerBtns[i]; break; }
          if (BTN_IS_FOLLOWING_RE.test(bt)) { iFollow = true; outgoingRequest = false; profileFollowBtn = headerBtns[i]; break; }
          if (BTN_IS_REQUESTED_RE.test(bt)) { iFollow = false; outgoingRequest = true; profileFollowBtn = headerBtns[i]; break; }
          if (BTN_IS_UNFOLLOWED_RE.test(bt)) { iFollow = false; outgoingRequest = false; profileFollowBtn = headerBtns[i]; break; }
        }
      }

      if (followers !== null || following !== null || iFollow !== null || followsMe !== null || outgoingRequest !== null) {
        recordStats(curHandle, followers, following, null, null, iFollow, followsMe, outgoingRequest);
      }

      if (curHandle === selfHandle) return;

      var entry = getStatsEntry(curHandle);
      if (!hasUsableStats(entry) || (entry && entry.followsMe === null)) {
        enqueueFetch(curHandle, true, false);
        scheduleRelBatch();
      }

      var display = formatBadgeDisplay(entry, curHandle, false);
      var heading = headerScope.querySelector('h1, h2');
      var histAttr = (display && display.historyAttr) ? display.historyAttr : '';
      if (heading) {
        if (histAttr) {
          if (heading.getAttribute('data-omni-ff-name-hist') !== histAttr) heading.setAttribute('data-omni-ff-name-hist', histAttr);
        } else if (heading.hasAttribute('data-omni-ff-name-hist')) {
          heading.removeAttribute('data-omni-ff-name-hist');
        }
      }
      if (profileFollowBtn) {
        var highlightProfileBtn = histAttr === 'self' || histAttr === 'other' || histAttr === 'both';
        if (highlightProfileBtn) {
          if (profileFollowBtn.getAttribute('data-omni-ff-btn-hist') !== '1') profileFollowBtn.setAttribute('data-omni-ff-btn-hist', '1');
        } else if (profileFollowBtn.hasAttribute('data-omni-ff-btn-hist')) {
          profileFollowBtn.removeAttribute('data-omni-ff-btn-hist');
        }
      }

      if (!display || (!display.relText && !display.histText && !display.isFollowingHeavy)) {
        if (heading && heading.parentElement) {
          var staleBanner = findChildWrapByUser(heading.parentElement, curHandle);
          if (staleBanner && staleBanner.classList.contains('is-profile-banner')) staleBanner.remove();
        }
        return;
      }

      if (!heading || !heading.parentElement) return;
      ensureStyles();
      var existing = findChildWrapByUser(heading.parentElement, curHandle);
      if (!existing) {
        existing = document.createElement('span');
        existing.className = 'omni-ff-wrap is-profile-banner';
        existing.setAttribute('data-omni-ff-user', curHandle);
        try {
          heading.insertAdjacentElement('afterend', existing);
        } catch (_) {
          return;
        }
      }
      // プロフィール画面では相互ピル・フォロー履歴ピル・フォロー多め強調（文字なしの ▲ アイコンのみ）を簡潔に表示
      var bannerDisplay = {
        relKind: display.relKind,
        relText: display.relText,
        relTitle: display.relTitle,
        histKind: display.histKind,
        histText: display.histText,
        histTitle: display.histTitle,
        historyAttr: display.historyAttr,
        statsText: display.isFollowingHeavy ? '▲' : '',
        statsTitle: display.statsTitle,
        isFollowingHeavy: display.isFollowingHeavy
      };
      renderWrapContents(existing, bannerDisplay, curHandle, false);
    } catch (_) {}
  }

  var io = null;
  try {
    if (typeof IntersectionObserver === 'function') {
      io = new IntersectionObserver(function(entries) {
        for (var i = 0; i < entries.length; i++) {
          if (entries[i].isIntersecting) {
            var el = entries[i].target;
            var h = el.getAttribute('data-omni-ff-handle');
            if (h) enqueueFetch(h, false, false);
          }
        }
      }, { rootMargin: '200px' });
    }
  } catch (_) {}

  function applyBadgeToLink(a, handle) {
    var entry = getStatsEntry(handle);
    var display = formatBadgeDisplay(entry, handle, false);
    var histAttr = (display && display.historyAttr) ? display.historyAttr : '';
    if (histAttr) {
      ensureStyles();
      if (a.getAttribute('data-omni-ff-link-hist') !== histAttr) a.setAttribute('data-omni-ff-link-hist', histAttr);
    } else if (a.hasAttribute('data-omni-ff-link-hist')) {
      a.removeAttribute('data-omni-ff-link-hist');
    }
    if (!display || (!display.relText && !display.histText && !display.statsText)) {
      var oldNext = a.nextElementSibling;
      if (oldNext && oldNext.classList && oldNext.classList.contains('omni-ff-wrap') &&
          oldNext.getAttribute('data-omni-ff-user') === handle) {
        oldNext.remove();
      }
      return;
    }

    var next = a.nextElementSibling;
    if (next && next.classList && next.classList.contains('omni-ff-wrap') &&
        next.getAttribute('data-omni-ff-user') === handle) {
      renderWrapContents(next, display, handle, false);
      return;
    }

    var scope = a.closest('[data-omni-ff-row], header, [role="listitem"], li') || a.parentElement;
    if (scope) {
      var existing = findChildWrapByUser(scope, handle);
      if (existing) {
        if (!existing.classList.contains('is-row') && !existing.classList.contains('is-profile-banner')) {
          renderWrapContents(existing, display, handle, false);
        }
        return;
      }
    }

    ensureStyles();
    var wrap = document.createElement('span');
    wrap.className = 'omni-ff-wrap';
    wrap.setAttribute('data-omni-ff-user', handle);
    renderWrapContents(wrap, display, handle, false);
    try {
      a.insertAdjacentElement('afterend', wrap);
    } catch (_) {}
  }

  // ==================== アカウント条件フィルタ（F/FW絞り込み） ====================
  function postAccountFilterMessage(type, payload) {
    try {
      var poster = __omniPostMessage || (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function' ? window.chrome.webview.postMessage.bind(window.chrome.webview) : null);
      if (poster) {
        poster(JSON.stringify(Object.assign({ token: __OMNI_TOKEN__, type: type }, payload || {})));
        return true;
      }
    } catch (_) {}
    return false;
  }

  function reportAccountFilterState(active, matched, hidden, pending, autoFetching) {
    var key = (active ? '1' : '0') + ':' + (matched | 0) + ':' + (hidden | 0) + ':' + (pending | 0) + ':' + (autoFetching ? '1' : '0');
    if (key === afLastStateKey) return false;
    afLastStateKey = key;
    postAccountFilterMessage('omnisns:account-filter-state', {
      active: !!active,
      matched: matched | 0,
      hidden: hidden | 0,
      pending: pending | 0,
      autoFetching: !!autoFetching
    });
    try {
      window.dispatchEvent(new CustomEvent('omnisns:af-updated', {
        detail: { active: !!active, matched: matched | 0, hidden: hidden | 0, pending: pending | 0, autoFetching: !!autoFetching }
      }));
    } catch (_) {}
    return true;
  }

  function afResetPagination(nextKey) {
    afActiveContextKey = nextKey || '';
    afEmptyPulseCount = 0;
    afReachedEnd = false;
    afPulseInProgress = false;
    afAutoFetching = false;
    if (afCooldownTimer) {
      clearTimeout(afCooldownTimer);
      afCooldownTimer = null;
    }
  }

  function afIsScrollableBox(el) {
    if (!el || el === document.body || el === document.documentElement) return true;
    try {
      var oy = window.getComputedStyle(el).overflowY;
      return oy === 'auto' || oy === 'scroll' || oy === 'overlay';
    } catch (_) {
      return false;
    }
  }

  function afFindScrollContainer(ctx) {
    try {
      var candidates = [ctx.root].concat(Array.prototype.slice.call(ctx.root.querySelectorAll('div, ul')));
      var best = null;
      var bestScore = 0;
      for (var i = 0; i < candidates.length && i < 200; i++) {
        var el = candidates[i];
        if (el === document.body || el === document.documentElement) continue;
        if (!afIsScrollableBox(el)) continue;
        var ch = el.clientHeight || 0;
        if (ch < 100) continue;
        var hasRow = !!el.querySelector('[data-omni-ff-row]');
        var score = ch + (hasRow ? 10000 : 0);
        if (score > bestScore) {
          bestScore = score;
          best = el;
        }
      }
      if (best) return best;
    } catch (_) {}
    return ctx.isDialog ? ctx.root : (document.scrollingElement || document.documentElement);
  }

  function findAccountFilterListContext(activeDialog) {
    var pathname = (window.location && window.location.pathname) || '';
    var search = (window.location && window.location.search) || '';
    var full = pathname + search;
    if (activeDialog && activeDialog.querySelector('[data-omni-ff-row]')) {
      return {
        root: activeDialog,
        isDialog: true,
        owner: getCurrentProfileHandleFromUrl() || '',
        key: 'afdlg:' + full
      };
    }
    var mainEl = document.querySelector('main, [role="main"]') || document.body;
    if (!mainEl) return null;
    if (platform === 'bluesky') {
      var bsMatch = /^\/profile\/([^\/?#]+)\/(followers|follows|known-followers|lists\/[^\/?#]+|post\/[^\/?#]+\/(?:liked-by|reposted-by|quotes))(\/|$)/i.exec(pathname);
      if (bsMatch || /^\/(?:search|starter-pack)(?:\/|$)/i.test(pathname)) {
        var owner = bsMatch ? normalizeHandle(bsMatch[1]) : '';
        return { root: mainEl, isDialog: false, owner: owner, key: 'afbsky:' + full };
      }
    }
    if (/(?:followers|following|follows|known-followers|liked-by|reposted-by|starter-pack|friends|members|people|users|search|lists)/i.test(full)) {
      return {
        root: mainEl,
        isDialog: false,
        owner: getCurrentProfileHandleFromUrl() || '',
        key: 'afpage:' + full
      };
    }
    var rows = mainEl.querySelectorAll('[data-omni-ff-row]');
    var listRowCount = 0;
    for (var i = 0; i < rows.length && listRowCount < 2; i++) {
      if (!rows[i].closest('header, nav, [role="navigation"], [data-testid*="feedItem"], [data-testid*="postThreadItem"]')) {
        listRowCount++;
      }
    }
    if (listRowCount >= 2) {
      return {
        root: mainEl,
        isDialog: false,
        owner: getCurrentProfileHandleFromUrl() || '',
        key: 'afrows:' + full
      };
    }
    return null;
  }

  function resolveFilterHideTarget(row, listRoot, handle, owner) {
    var cur = row;
    try {
      for (var step = 0; step < 3 && cur && cur.parentElement && cur.parentElement !== listRoot && cur.parentElement !== document.body; step++) {
        var parent = cur.parentElement;
        var tag = parent.tagName;
        if (tag === 'MAIN' || tag === 'UL' || tag === 'OL' || tag === 'SECTION' || tag === 'HEADER' || tag === 'NAV' || tag === 'ARTICLE') break;
        if (afIsScrollableBox(parent)) break;
        if (parent.children && parent.children.length > 2) break;
        if (parent.querySelector('input, h1, h2, [role="heading"], [role="tablist"]')) break;
        if (parent.querySelectorAll('[data-omni-ff-row]').length !== 1) break;
        var pLinks = parent.querySelectorAll('a[href]');
        var hasOtherUser = false;
        for (var li = 0; li < pLinks.length && li < 12; li++) {
          var lh = extractHandleFromLink(pLinks[li]);
          if (lh && lh !== handle && lh !== owner) {
            hasOtherUser = true;
            break;
          }
        }
        if (hasOtherUser) break;
        cur = parent;
      }
    } catch (_) {}
    return cur;
  }

  function evaluateAccountFilter(entry, handle) {
    if (!isAccountFilterActive()) return 'match';
    if (!handle || handle === selfHandle) return 'match';
    var cfg = accountFilterConfig;
    var needFollowing = cfg.minFollowing !== null || cfg.maxFollowing !== null;
    var needFollowers = cfg.minFollowers !== null || cfg.maxFollowers !== null;
    var needOneway = cfg.minOnewayHours !== null || cfg.maxOnewayHours !== null;
    var alias = idToHandleMap[handle] || '';
    var did = userIdMap[handle] ? String(userIdMap[handle]).toLowerCase() : '';
    var isBusy = !!(inFlight[handle] || queuedSet[handle] || (alias && (inFlight[alias] || queuedSet[alias])));
    var hasFailed = !!(failedMap[handle] || (alias && failedMap[alias]));

    if (needOneway) {
      var iFollow = entry && typeof entry.iFollow === 'boolean' ? entry.iFollow : (selfFollowingSet[handle] ? true : null);
      var followsMe = entry && typeof entry.followsMe === 'boolean' ? entry.followsMe : (selfFollowersSet[handle] ? true : null);
      if (iFollow === false || followsMe === true) return 'hide';

      var fTs = getFollowedAtTs(handle);
      var needTimestamp = (cfg.minOnewayHours !== null && cfg.minOnewayHours > 0) || cfg.maxOnewayHours !== null;
      if (fTs > 0) {
        var elapsedMs = Math.max(0, Date.now() - fTs);
        if (cfg.minOnewayHours !== null && elapsedMs < cfg.minOnewayHours * 3600000) return 'hide';
        if (cfg.maxOnewayHours !== null && elapsedMs > cfg.maxOnewayHours * 3600000) return 'hide';
      } else if (needTimestamp && platform !== 'bluesky') {
        return 'hide';
      }

      if (iFollow !== true || followsMe !== false) {
        if (!canActiveFetchPlatform()) return 'hide';
        if (hasFailed && !isBusy) return 'hide';
        var canFetchRelBatch = (platform === 'instagram' || platform === 'bluesky' || platform === 'mastodon') &&
          !!(userIdMap[handle] || (platform === 'bluesky' && handle.indexOf('did:') === 0));
        var relAlreadyQueried = !!(relQueriedMap[handle] || (alias && relQueriedMap[alias]) || (did && relQueriedMap[did]));
        if (canFetchRelBatch) {
          if (platform === 'bluesky' && !selfDid && !selfHandle && !selfDidFetchStarted && hasUsableStats(entry)) {
            return 'hide';
          }
          if (relAlreadyQueried && !relBatchRunning && !isBusy) return 'hide';
          return 'pending';
        }
        if (hasUsableStats(entry)) {
          if (!isBusy) return 'hide';
          return 'pending';
        }
        return 'pending';
      }

      if (needTimestamp && fTs <= 0) return 'hide';
    }

    var hasFollowing = !!(entry && typeof entry.following === 'number');
    var hasFollowers = !!(entry && typeof entry.followers === 'number');
    if ((needFollowing && !hasFollowing) || (needFollowers && !hasFollowers)) {
      if (hasFailed && !isBusy) return 'hide';
      return 'pending';
    }
    if (cfg.minFollowing !== null && entry.following < cfg.minFollowing) return 'hide';
    if (cfg.maxFollowing !== null && entry.following > cfg.maxFollowing) return 'hide';
    if (cfg.minFollowers !== null && entry.followers < cfg.minFollowers) return 'hide';
    if (cfg.maxFollowers !== null && entry.followers > cfg.maxFollowers) return 'hide';
    return 'match';
  }

  function clearAccountFilterDom() {
    try {
      if (document.documentElement) {
        document.documentElement.classList.remove('omni-af-active');
      }
      var marked = document.querySelectorAll('[data-omni-af-state], [data-omni-af-tail-probe]');
      for (var i = 0; i < marked.length; i++) {
        marked[i].removeAttribute('data-omni-af-state');
        marked[i].removeAttribute('data-omni-af-tail-probe');
      }
      var sp = document.getElementById('omni-af-spacer');
      if (sp && sp.parentNode) sp.parentNode.removeChild(sp);
    } catch (_) {}
  }

  function triggerAfPaginationPulse(ctx, scrollEl, matchedTargets, allTargets, statsSnap) {
    afPulseInProgress = true;
    afAutoFetching = true;
    afLastPulseAt = Date.now();
    var beforeTotal = allTargets.length;
    var beforeSeq = afApiBatchSeq;
    reportAccountFilterState(true, statsSnap.matched, statsSnap.hidden, statsSnap.pending, true);

    var anchorRow = matchedTargets.length > 0 ? matchedTargets[matchedTargets.length - 1] : allTargets[allTargets.length - 1];
    var spacer = document.getElementById('omni-af-spacer');
    if (!spacer) {
      spacer = document.createElement('div');
      spacer.id = 'omni-af-spacer';
      spacer.setAttribute('aria-hidden', 'true');
    }
    var pushPx = Math.max(1400, (window.innerHeight || 800) * 2);
    spacer.style.cssText = 'display:block;width:1px;height:' + pushPx + 'px;flex-shrink:0;pointer-events:none;opacity:0;';
    try {
      if (anchorRow && anchorRow.parentNode) anchorRow.after(spacer);
      else ctx.root.appendChild(spacer);
    } catch (_) {}

    var raf = window.requestAnimationFrame || function(fn) { setTimeout(fn, 16); };
    raf(function() {
      raf(function() {
        try {
          spacer.style.height = '0px';
          var tailRows = allTargets.slice(-3);
          for (var ti = 0; ti < tailRows.length; ti++) {
            if (tailRows[ti].getAttribute('data-omni-af-state') === 'hide') {
              tailRows[ti].setAttribute('data-omni-af-tail-probe', '1');
            }
          }
          var isDocScroll = scrollEl === document.scrollingElement || scrollEl === document.documentElement || scrollEl === document.body;
          if (!isDocScroll && scrollEl && matchedTargets.length < AF_MIN_VISIBLE_MATCHES) {
            var maxTop = Math.max(0, scrollEl.scrollHeight - scrollEl.clientHeight);
            if (maxTop > 0 && maxTop <= 240) scrollEl.scrollTop = maxTop;
          }
          if (scrollEl && scrollEl !== window) scrollEl.dispatchEvent(new Event('scroll', { bubbles: true }));
          ctx.root.dispatchEvent(new Event('scroll', { bubbles: true }));
          window.dispatchEvent(new Event('scroll'));
          setTimeout(function() {
            try {
              if (spacer.parentNode) spacer.parentNode.removeChild(spacer);
              for (var k = 0; k < tailRows.length; k++) tailRows[k].removeAttribute('data-omni-af-tail-probe');
            } catch (_) {}
          }, 150);
        } catch (_) {}

        setTimeout(function() {
          afPulseInProgress = false;
          var nowRows = ctx.root ? ctx.root.querySelectorAll('[data-omni-ff-row]').length : 0;
          if (nowRows > beforeTotal || afApiBatchSeq > beforeSeq) {
            afEmptyPulseCount = 0;
          } else {
            afEmptyPulseCount++;
            if (afEmptyPulseCount >= AF_MAX_EMPTY_PULSES) {
              afReachedEnd = true;
              afAutoFetching = false;
            }
          }
          scheduleRenderBadges(40);
        }, 760);
      });
    });
  }

  function maybeAfAutoFetchNextPage(ctx, matchedTargets, allTargets, statsSnap) {
    if (!isAccountFilterActive() || !ctx || !ctx.root) {
      afAutoFetching = false;
      return;
    }
    if (afPulseInProgress || statsSnap.pending > 0 || afReachedEnd || allTargets.length === 0) {
      if (afReachedEnd) afAutoFetching = false;
      return;
    }
    var scrollEl = afFindScrollContainer(ctx);
    var isDocScroll = scrollEl === document.scrollingElement || scrollEl === document.documentElement || scrollEl === document.body;
    var viewportBottom = isDocScroll
      ? (window.innerHeight || document.documentElement.clientHeight || 700)
      : scrollEl.getBoundingClientRect().bottom;
    var needsMore = false;
    if (matchedTargets.length === 0) {
      needsMore = true;
    } else {
      var lastRect = matchedTargets[matchedTargets.length - 1].getBoundingClientRect();
      if (viewportBottom - lastRect.bottom > -180) {
        needsMore = true;
      } else if (matchedTargets.length < AF_MIN_VISIBLE_MATCHES) {
        var viewH = isDocScroll ? viewportBottom : (scrollEl.clientHeight || 0);
        var scrollH = isDocScroll
          ? Math.max(scrollEl.scrollHeight || 0, document.body ? document.body.scrollHeight : 0)
          : (scrollEl.scrollHeight || 0);
        if (scrollH <= viewH + 100) needsMore = true;
      }
    }
    if (!needsMore) {
      afAutoFetching = false;
      return;
    }
    var elapsed = Date.now() - afLastPulseAt;
    if (elapsed < AF_PULSE_COOLDOWN_MS) {
      afAutoFetching = true;
      if (!afCooldownTimer) {
        afCooldownTimer = setTimeout(function() {
          afCooldownTimer = null;
          scheduleRenderBadges(20);
        }, AF_PULSE_COOLDOWN_MS - elapsed + 20);
      }
      return;
    }
    triggerAfPaginationPulse(ctx, scrollEl, matchedTargets, allTargets, statsSnap);
  }

  function applyAccountFilter(activeDialog) {
    if (!isAccountFilterActive()) {
      var hadActive = !!(document.documentElement && document.documentElement.classList.contains('omni-af-active'));
      if (hadActive || document.querySelector('[data-omni-af-state]')) {
        clearAccountFilterDom();
      }
      afResetPagination('');
      reportAccountFilterState(false, 0, 0, 0, false);
      return;
    }

    ensureStyles();
    if (document.documentElement) {
      document.documentElement.classList.add('omni-af-active');
    }

    var ctx = findAccountFilterListContext(activeDialog);
    if (!ctx || !ctx.root) {
      var stray = document.querySelectorAll('[data-omni-af-state]');
      for (var si = 0; si < stray.length; si++) {
        stray[si].removeAttribute('data-omni-af-state');
        stray[si].removeAttribute('data-omni-af-tail-probe');
      }
      afResetPagination('');
      reportAccountFilterState(false, 0, 0, 0, false);
      return;
    }

    if (ctx.key !== afActiveContextKey) {
      afResetPagination(ctx.key);
    }

    var rows = ctx.root.querySelectorAll('[data-omni-ff-row]');
    var activeTargets = typeof Set === 'function' ? new Set() : null;
    var allTargets = [];
    var matchedTargets = [];
    var matched = 0;
    var hidden = 0;
    var pending = 0;

    for (var i = 0; i < rows.length; i++) {
      var row = rows[i];
      if (row.closest('header, nav, [role="navigation"], [data-testid*="feedItem"], [data-testid*="postThreadItem"]')) continue;
      var handle = (row.getAttribute('data-omni-ff-row') || '').trim();
      if (!handle) continue;
      if (ctx.owner && handle === ctx.owner) continue;
      var target = resolveFilterHideTarget(row, ctx.root, handle, ctx.owner);
      if (activeTargets) {
        if (activeTargets.has(target)) continue;
        activeTargets.add(target);
      }
      var entry = getStatsEntry(handle);
      var state = evaluateAccountFilter(entry, handle);
      if (state === 'pending') {
        var needStatsForFilter = accountFilterConfig.minFollowing !== null ||
          accountFilterConfig.maxFollowing !== null ||
          accountFilterConfig.minFollowers !== null ||
          accountFilterConfig.maxFollowers !== null;
        var needOnewayRel = (accountFilterConfig.minOnewayHours !== null || accountFilterConfig.maxOnewayHours !== null) &&
          (!entry || entry.followsMe === null || entry.iFollow === null);
        var hasRelBatchId = (platform === 'instagram' || platform === 'bluesky' || platform === 'mastodon') &&
          !!(userIdMap[handle] || (platform === 'bluesky' && handle.indexOf('did:') === 0));
        if (needOnewayRel && hasRelBatchId) {
          scheduleRelBatch(80);
          if (needStatsForFilter && !hasUsableStats(entry)) {
            enqueueFetch(handle, false, false);
          }
        } else {
          enqueueFetch(handle, false, false);
        }
        pending++;
      } else if (state === 'hide') {
        hidden++;
      } else {
        matched++;
        matchedTargets.push(target);
      }
      if (target.getAttribute('data-omni-af-state') !== state) {
        target.setAttribute('data-omni-af-state', state);
      }
      if (state === 'match' && target.hasAttribute('data-omni-af-tail-probe')) {
        target.removeAttribute('data-omni-af-tail-probe');
      }
      allTargets.push(target);
    }

    // コンテキスト外や再利用で不要になった古い属性を除去
    var prevMarked = document.querySelectorAll('[data-omni-af-state]');
    for (var pi = 0; pi < prevMarked.length; pi++) {
      var pm = prevMarked[pi];
      if (activeTargets && !activeTargets.has(pm)) {
        pm.removeAttribute('data-omni-af-state');
        pm.removeAttribute('data-omni-af-tail-probe');
      }
    }

    var snap = { matched: matched, hidden: hidden, pending: pending };
    if (pending === 0 && allTargets.length > 0) {
      maybeAfAutoFetchNextPage(ctx, matchedTargets, allTargets, snap);
    } else if (pending > 0) {
      afAutoFetching = false;
    }
    reportAccountFilterState(true, matched, hidden, pending, afAutoFetching);
  }

  function sanitizeAfBound(val) {
    if (val === null || val === undefined || val === '') return null;
    var n = Number(val);
    if (!isFinite(n) || n < 0) return null;
    return Math.min(1000000000, Math.floor(n));
  }

  function sanitizeAfHoursBound(val) {
    if (val === null || val === undefined || val === '') return null;
    var n = Number(val);
    if (!isFinite(n) || n < 0) return null;
    return Math.min(100000, Math.floor(n));
  }

  window.__omniAccountFilterApplyConfig = function(cfg) {
    if (!cfg || typeof cfg !== 'object') return;
    var minF = sanitizeAfBound(cfg.minFollowing);
    var maxF = sanitizeAfBound(cfg.maxFollowing);
    if (minF !== null && maxF !== null && minF > maxF) { var tmp1 = minF; minF = maxF; maxF = tmp1; }
    var minFw = sanitizeAfBound(cfg.minFollowers);
    var maxFw = sanitizeAfBound(cfg.maxFollowers);
    if (minFw !== null && maxFw !== null && minFw > maxFw) { var tmp2 = minFw; minFw = maxFw; maxFw = tmp2; }
    var minOw = sanitizeAfHoursBound(cfg.minOnewayHours);
    var maxOw = sanitizeAfHoursBound(cfg.maxOnewayHours);
    if (minOw !== null && maxOw !== null && minOw > maxOw) { var tmp3 = minOw; minOw = maxOw; maxOw = tmp3; }
    accountFilterConfig = {
      enabled: !!cfg.enabled,
      minFollowing: minF,
      maxFollowing: maxF,
      minFollowers: minFw,
      maxFollowers: maxFw,
      minOnewayHours: minOw,
      maxOnewayHours: maxOw
    };
    afLastStateKey = '';
    afReachedEnd = false;
    afEmptyPulseCount = 0;
    if (!isAccountFilterActive()) {
      clearAccountFilterDom();
      reportAccountFilterState(false, 0, 0, 0, false);
    } else {
      ensureStyles();
      if (pageBooted) {
        scanAndRender();
      } else {
        scheduleRenderBadges(30);
      }
    }
  };
  window.__omniEvaluateAccountFilter = function(entry, handle) {
    return evaluateAccountFilter(entry, handle);
  };

  function findTopVisibleDialog() {
    try {
      var dlgs = document.querySelectorAll('[role="dialog"]');
      for (var i = dlgs.length - 1; i >= 0; i--) {
        var d = dlgs[i];
        var r = d.getBoundingClientRect();
        if (r.width > 140 && r.height > 140 && d.querySelector('a[href], button, [role="button"]')) {
          return d;
        }
      }
    } catch (_) {}
    return null;
  }

  function scanAndRender() {
    detectDynamicPlatformFromDom();
    detectPageTheme();
    if (isChatOnlyPlatform) return;
    detectSelfAccountFromDom();

    // フォロワー/フォロー一覧モーダルが開いている場合は最前面の可視ダイアログ内のみ優先スキャン（背景ページの過剰走査を防止）
    var activeDialog = findTopVisibleDialog();
    if (activeDialog) {
      scanFollowListRows(activeDialog);
      applyAccountFilter(activeDialog);
      scheduleRelBatch(160);
      return;
    }

    scanCurrentProfilePage();
    scanFollowListRows(null);

    var links = document.querySelectorAll('a[href]');
    var maxLinks = platform === 'instagram' ? 1200 : 4000;
    for (var i = 0; i < links.length && i < maxLinks; i++) {
      var a = links[i];
      if (a.closest('[data-omni-ff-row], .omni-ff-wrap')) continue;
      var curHref = a.getAttribute('href') || '';
      var prevHref = a.getAttribute('data-omni-ff-href');
      var handle = a.getAttribute('data-omni-ff-handle');
      if (prevHref !== null && prevHref !== curHref) {
        // React 仮想リスト等で <a> の href が差し替わった場合は再解析し、旧バッジを掃除
        var oldNext = a.nextElementSibling;
        if (oldNext && oldNext.classList && oldNext.classList.contains('omni-ff-wrap')) {
          oldNext.remove();
        }
        a.removeAttribute('data-omni-ff-handle');
        a.removeAttribute('data-omni-ff-target');
        a.removeAttribute('data-omni-ff-link-hist');
        handle = null;
      }
      if (handle === '') continue;
      if (handle === null) {
        handle = extractHandleFromLink(a);
        a.setAttribute('data-omni-ff-href', curHref);
        a.setAttribute('data-omni-ff-handle', handle || '');
        if (handle && !a.__omniFfHoverBound) {
          a.__omniFfHoverBound = true;
          a.addEventListener('pointerenter', function() {
            var hh = this.getAttribute('data-omni-ff-handle');
            if (hh) {
              enqueueFetch(hh, true, false);
              scheduleRelBatch(120);
            }
          }, { passive: true });
        }
      }
      if (handle) {
        var targetState = a.getAttribute('data-omni-ff-target');
        if (targetState === null) {
          if (isBadgeTargetLink(a, handle)) {
            a.setAttribute('data-omni-ff-target', '1');
            targetState = '1';
            if (io) io.observe(a);
          } else {
            a.setAttribute('data-omni-ff-target', '0');
            targetState = '0';
          }
        }
        if (targetState === '1') {
          var ent = getStatsEntry(handle);
          if (hasAnyDisplayData(ent, handle) || a.hasAttribute('data-omni-ff-link-hist')) {
            applyBadgeToLink(a, handle);
          }
          var needStats = !hasUsableStats(ent);
          var needRel = handle !== selfHandle && (!ent || ent.followsMe === null) && (!!userIdMap[handle] || (platform === 'bluesky' && handle.indexOf('did:') === 0));
          if ((needStats || needRel) && isInViewport(a)) {
            if (needStats) {
              enqueueFetch(handle, false, false);
            } else if (needRel) {
              scheduleRelBatch(160);
            }
          }
        }
      }
    }
    applyAccountFilter(null);
    scheduleRelBatch();
  }

  var deferredWhileHidden = false;

  function scheduleRenderBadges(delayMs) {
    if (!pageBooted) return;
    // 非表示（バックグラウンドタブ）中は DOM 全走査を行わず、表示復帰時に 1 回だけまとめて走査する
    if (document.visibilityState === 'hidden') {
      deferredWhileHidden = true;
      return;
    }
    if (renderTimer) return;
    var wait = typeof delayMs === 'number' ? delayMs : (platform === 'instagram' ? 300 : 200);
    renderTimer = setTimeout(function() {
      renderTimer = null;
      runWhenIdle(scanAndRender, 500);
    }, wait);
  }

  loadCache();

  function hookHistory() {
    try {
      var origPush = history.pushState;
      var origReplace = history.replaceState;
      if (typeof origPush === 'function') {
        history.pushState = function() {
          var r = origPush.apply(this, arguments);
          scheduleRenderBadges(320);
          return r;
        };
      }
      if (typeof origReplace === 'function') {
        history.replaceState = function() {
          var r = origReplace.apply(this, arguments);
          scheduleRenderBadges(320);
          return r;
        };
      }
      window.addEventListener('popstate', function() { scheduleRenderBadges(320); }, { passive: true });
    } catch (_) {}
  }

  function isOwnMutationNode(node) {
    if (!node || node.nodeType !== 1) return false;
    var cl = node.classList;
    return !!(cl && (cl.contains('omni-ff-wrap') || cl.contains('omni-ff-badge') || cl.contains('omni-ff-rel') || cl.contains('omni-ff-hist')));
  }

  function startAfterInitialPaint() {
    if (pageBooted) return;
    pageBooted = true;
    runWhenIdle(function() {
      scanSsrScripts();
      scanAndRender();
    }, 900);
    try {
      window.addEventListener('scroll', function(ev) {
        var now = Date.now();
        if (ev && ev.isTrusted && afReachedEnd && now - afLastPulseAt > 1500 && now - afLastUserScrollAt > 800) {
          afReachedEnd = false;
          afEmptyPulseCount = Math.max(0, AF_MAX_EMPTY_PULSES - 2);
        }
        if (!ev || ev.isTrusted) afLastUserScrollAt = now;
        if (now - lastScrollScanAt < 260) return;
        lastScrollScanAt = now;
        scheduleRenderBadges(260);
      }, { capture: true, passive: true });
    } catch (_) {}
    try {
      document.addEventListener('visibilitychange', function() {
        if (document.visibilityState === 'visible' && deferredWhileHidden) {
          deferredWhileHidden = false;
          scheduleRenderBadges(60);
        }
      });
    } catch (_) {}
    try {
      if (typeof MutationObserver === 'function' && document.body) {
        var mo = new MutationObserver(function(mutations) {
          if (document.visibilityState === 'hidden') {
            deferredWhileHidden = true;
            return;
          }
          for (var i = 0; i < mutations.length; i++) {
            var added = mutations[i].addedNodes;
            if (added && added.length > 0) {
              for (var j = 0; j < added.length; j++) {
                if (!isOwnMutationNode(added[j])) {
                  scheduleRenderBadges();
                  return;
                }
              }
            }
          }
        });
        mo.observe(document.body, { childList: true, subtree: true });
      }
    } catch (_) {}
    setTimeout(function() { scanSsrScripts(); scheduleRenderBadges(100); }, 2200);
    setInterval(function() {
      if (document.visibilityState === 'visible') {
        runWhenIdle(scanAndRender, 800);
        var maxW = platform === 'instagram' ? igConcurrency : 1;
        if (activeWorkers < maxW && queue.length > 0 && Date.now() >= backoffUntil) {
          processQueue();
        }
      }
    }, 5000);
  }

  function boot() {
    window.__omniResolveProfileHandle = getCurrentProfileHandleFromUrl;
    window.__omniExtractHandleFromRow = extractHandleFromRow;
    postAccountFilterMessage('omnisns:account-filter-get-config', {});
    postFollowHistoryMessage('omnisns:follow-history-get', { platformKey: getFollowHistoryPlatformKey() });
    try {
      window.addEventListener('storage', function(ev) {
        if (ev && ev.key === FOLLOWED_AT_KEY) {
          loadFollowedAtFromStorage();
          scheduleRenderBadges(80);
        } else if (ev && ev.key === FOLLOW_HISTORY_KEY) {
          loadFollowHistoryFromStorage();
          scheduleRenderBadges(80);
        }
      });
    } catch (_) {}
    injectInstagramPreconnects();
    detectDynamicPlatformFromDom();
    hookHistory();
    // 初回ページ読み込み・ハイドレーションをブロックしないよう load 完了後または最大 1200ms 後にスキャン開始
    if (document.readyState === 'complete') {
      setTimeout(startAfterInitialPaint, platform === 'instagram' ? 350 : 120);
    } else {
      window.addEventListener('load', function() {
        setTimeout(startAfterInitialPaint, platform === 'instagram' ? 280 : 80);
      }, { once: true });
      setTimeout(startAfterInitialPaint, platform === 'instagram' ? 1200 : 700);
    }
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', boot, { once: true });
  } else {
    boot();
  }
})();"#;

/// リンクやアカウント行の長押しで遷移先 URL を新規タブで開くスクリプト（Windows / Android 共通ロジック）。
pub const LONG_PRESS_NEW_TAB_JS: &str = r#"(function() {
  if (window !== window.top) return;
  if (window.__omniLongPressNewTabInstalled) return;
  window.__omniLongPressNewTabInstalled = true;

  var __OMNI_TOKEN__ = "__OMNI_BRIDGE_TOKEN__";
  var __omniPostMessage = (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function')
    ? window.chrome.webview.postMessage.bind(window.chrome.webview)
    : null;

  var HOLD_MS = 460;
  var MOVE_TOLERANCE_PX = 10;
  var activeTimer = null;
  var activePointerId = null;
  var startX = 0;
  var startY = 0;
  var suppressUntil = 0;
  var styleInjected = false;

  function ensureStyle() {
    if (styleInjected) return;
    var target = document.head || document.documentElement;
    if (!target) return;
    styleInjected = true;
    var st = document.createElement('style');
    st.id = 'omni-lp-style';
    st.textContent =
      '@keyframes omni-lp-ring {' +
      '  0% { transform: translate(-50%, -50%) scale(0.35); opacity: 0.92; }' +
      '  100% { transform: translate(-50%, -50%) scale(1.7); opacity: 0; }' +
      '}\n' +
      '.omni-lp-ripple {' +
      '  position: fixed; z-index: 2147483647; width: 42px; height: 42px;' +
      '  border-radius: 999px; border: 2.5px solid #38bdf8;' +
      '  background: rgba(56, 189, 248, 0.16); pointer-events: none;' +
      '  animation: omni-lp-ring 380ms cubic-bezier(0.2, 0.8, 0.2, 1) forwards;' +
      '}\n' +
      'a[href], a[href] * { -webkit-touch-callout: none !important; }';
    target.appendChild(st);
  }

  function showRipple(x, y) {
    ensureStyle();
    if (!document.body) return;
    try {
      var dot = document.createElement('div');
      dot.className = 'omni-lp-ripple';
      dot.style.left = Math.round(x) + 'px';
      dot.style.top = Math.round(y) + 'px';
      document.body.appendChild(dot);
      setTimeout(function() {
        if (dot.parentNode) dot.parentNode.removeChild(dot);
      }, 420);
    } catch (_) {}
  }

  function toHttpUrl(raw) {
    if (!raw || typeof raw !== 'string') return null;
    var trimmed = raw.trim();
    if (!trimmed || trimmed === '#' || /^javascript:/i.test(trimmed) || /^mailto:/i.test(trimmed) || /^tel:/i.test(trimmed)) {
      return null;
    }
    try {
      var parsed = new URL(trimmed, location.href);
      if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null;
      return parsed.href;
    } catch (_) {
      return null;
    }
  }

  function isEditableElement(el) {
    if (!el || typeof el.closest !== 'function') return false;
    return !!el.closest('input, textarea, select, [contenteditable="true"], [contenteditable=""], [contenteditable="plaintext-only"], [role="textbox"]');
  }

  function resolveTargetUrl(el) {
    if (!el || el.nodeType !== 1 || typeof el.closest !== 'function') return null;
    if (isEditableElement(el)) return null;

    var anchor = el.closest('a[href], area[href]');
    if (anchor) {
      var u1 = toHttpUrl(anchor.getAttribute('href'));
      if (u1) return u1;
    }

    var dataHolder = el.closest('[data-href], [data-url]');
    if (dataHolder) {
      var u2 = toHttpUrl(dataHolder.getAttribute('data-href') || dataHolder.getAttribute('data-url'));
      if (u2) return u2;
    }

    // フォロー・いいね等の操作ボタン自身を長押しした場合は誤爆させない
    if (el.closest('button, [role="button"]')) return null;

    // フォロー中・フォロワー行（data-omni-ff-row）の余白・表示名長押しでもプロフィール URL を解決する
    var ffRow = el.closest('[data-omni-ff-row]');
    if (ffRow) {
      var rowHandle = (ffRow.getAttribute('data-omni-ff-row') || '').trim().toLowerCase();
      var rowLinks = ffRow.querySelectorAll('a[href]');
      var firstValid = null;
      for (var i = 0; i < rowLinks.length; i++) {
        var candidate = toHttpUrl(rowLinks[i].getAttribute('href'));
        if (!candidate) continue;
        if (!firstValid) firstValid = candidate;
        if (rowHandle && candidate.toLowerCase().indexOf(rowHandle) >= 0) {
          return candidate;
        }
      }
      if (firstValid) return firstValid;
    }

    // 小型リンクカード（単一リンクのみ含む）の長押しフォールバック
    var card = el.closest('[role="link"], [role="listitem"], li');
    if (card) {
      try {
        var r = card.getBoundingClientRect();
        if (r.height > 0 && r.height <= 160) {
          var links = card.querySelectorAll('a[href]');
          var distinct = null;
          var multi = false;
          for (var j = 0; j < links.length; j++) {
            var u = toHttpUrl(links[j].getAttribute('href'));
            if (!u) continue;
            if (!distinct) distinct = u;
            else if (distinct !== u) { multi = true; break; }
          }
          if (distinct && !multi) return distinct;
        }
      } catch (_) {}
    }

    return null;
  }

  function postOpenNewTab(url) {
    try {
      var poster = __omniPostMessage || (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function' ? window.chrome.webview.postMessage.bind(window.chrome.webview) : null);
      if (poster) {
        poster(JSON.stringify({ token: __OMNI_TOKEN__, type: 'omnisns:open-new-tab', url: url }));
        return true;
      }
      if (window.OmniFollowBridge && typeof window.OmniFollowBridge.onOpenNewTab === 'function') {
        window.OmniFollowBridge.onOpenNewTab(url);
        return true;
      }
    } catch (_) {}
    return false;
  }

  function cancelPress() {
    if (activeTimer) {
      clearTimeout(activeTimer);
      activeTimer = null;
    }
    activePointerId = null;
  }

  document.addEventListener('pointerdown', function(e) {
    if (!e || e.isTrusted === false) return;
    if (e.ctrlKey || e.altKey || e.metaKey || e.shiftKey) return;
    var isTouchLike = e.pointerType === 'touch' || e.pointerType === 'pen';
    if (!isTouchLike && e.button !== 0) return;

    // 複数本指タッチ（ピンチ等）は即キャンセル
    if (activePointerId !== null) {
      cancelPress();
      return;
    }

    var target = e.target;
    if (target && target.nodeType !== 1) target = target.parentElement;
    var url = resolveTargetUrl(target);
    if (!url) return;

    ensureStyle();
    activePointerId = e.pointerId;
    startX = e.clientX;
    startY = e.clientY;
    var capturedUrl = url;

    activeTimer = setTimeout(function() {
      activeTimer = null;
      activePointerId = null;
      suppressUntil = Date.now() + 750;
      try {
        var sel = window.getSelection && window.getSelection();
        if (sel && sel.removeAllRanges) sel.removeAllRanges();
      } catch (_) {}
      showRipple(startX, startY);
      postOpenNewTab(capturedUrl);
    }, HOLD_MS);
  }, true);

  document.addEventListener('pointermove', function(e) {
    if (activePointerId === null || !e || e.pointerId !== activePointerId) return;
    var dx = e.clientX - startX;
    var dy = e.clientY - startY;
    if ((dx * dx + dy * dy) > (MOVE_TOLERANCE_PX * MOVE_TOLERANCE_PX)) {
      cancelPress();
    }
  }, true);

  document.addEventListener('pointerup', function(e) {
    if (activePointerId !== null && (!e || e.pointerId === activePointerId)) {
      cancelPress();
    }
  }, true);

  document.addEventListener('pointercancel', cancelPress, true);
  window.addEventListener('scroll', cancelPress, { capture: true, passive: true });
  window.addEventListener('wheel', cancelPress, { capture: true, passive: true });
  window.addEventListener('blur', cancelPress);
  document.addEventListener('visibilitychange', cancelPress);

  function maybeSuppressEvent(e) {
    if (Date.now() <= suppressUntil) {
      e.preventDefault();
      e.stopPropagation();
      if (typeof e.stopImmediatePropagation === 'function') {
        e.stopImmediatePropagation();
      }
      return false;
    }
  }

  document.addEventListener('click', maybeSuppressEvent, true);
  document.addEventListener('contextmenu', maybeSuppressEvent, true);
})();"#;

/// Jev（TypeSafe System One）による自由入力分類フィルタスクリプト（全 SNS 対応 / OFF 時はゼロ負荷）。
pub const JEV_FILTER_JS: &str = r#"(function() {
  if (window !== window.top) return;
  if (window.__omniJevInstalled) return;
  window.__omniJevInstalled = true;

  var __OMNI_TOKEN__ = "__OMNI_BRIDGE_TOKEN__";
  var __omniPostMessage = (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function')
    ? window.chrome.webview.postMessage.bind(window.chrome.webview)
    : null;

  var host = (location.hostname || '').toLowerCase();
  var IS_INSTAGRAM = host === 'instagram.com' || host.endsWith('.instagram.com');
  var IS_TIKTOK = host === 'tiktok.com' || host.endsWith('.tiktok.com');
  var IS_THREADS = host === 'threads.net' || host.endsWith('.threads.net') || host === 'threads.com' || host.endsWith('.threads.com');
  var IS_BLUESKY = host === 'bsky.app' || host.endsWith('.bsky.app');
  var IS_X = host === 'x.com' || host.endsWith('.x.com') || host === 'twitter.com' || host.endsWith('.twitter.com');

  function detectPlatform() {
    if (IS_INSTAGRAM) return 'instagram';
    if (IS_TIKTOK) return 'tiktok';
    if (IS_THREADS) return 'threads';
    if (IS_BLUESKY) return 'bluesky';
    if (IS_X) return 'x';
    if (host.indexOf('facebook.com') >= 0) return 'facebook';
    if (host.indexOf('youtube.com') >= 0) return 'youtube';
    if (host.indexOf('mixi.social') >= 0 || host.indexOf('mixi2') >= 0) return 'mixi2';
    if (host.indexOf('misskey') >= 0) return 'misskey';
    if (host.indexOf('mastodon') >= 0 || host.indexOf('mstdn') >= 0) return 'mastodon';
    if (host.indexOf('reddit.com') >= 0) return 'reddit';
    if (host.indexOf('note.com') >= 0) return 'note';
    return 'sns';
  }

  var PLATFORM = detectPlatform();
  var RESERVED = new Set([
    'explore', 'direct', 'reels', 'stories', 'accounts', 'p', 'reel', 'tv',
    'about', 'legal', 'privacy', 'terms', 'session', 'challenge', 'oauth',
    'graphql', 'api', 'nametag', 'directory', 'topics', 'web', 'threads',
    'foryou', 'following', 'followers', 'friends', 'live', 'upload', 'messages',
    'search', 'tag', 'music', 'tiktok', 'home', 'notifications', 'settings',
    'compose', 'i', 'intent', 'hashtag', 'lists', 'bookmarks', 'communities',
    'login', 'signup', 'register', 'help', 'support', 'profile', 'post', 'status'
  ]);
  var USERNAME_RE = /^[A-Za-z0-9._-]{1,64}$/;
  var API_URL_RE = IS_TIKTOK
    ? /(\/api\/user\/list|\/user\/(follower|following)|\/aweme\/v\d+\/user\/(follower|following)|\/relations\/)/i
    : (IS_INSTAGRAM
        ? /(\/api\/v1\/friendships\/|\/api\/v1\/accounts\/|\/graphql|followers|following)/i
        : /(followers|following|follows|friendships|getFollowers|getFollows|searchActors|UserBy|Following|Followers)/i);
  var FRIENDSHIPS_LIST_RE = IS_TIKTOK
    ? /(\/api\/user\/list|\/user\/(follower|following)\/list|\/aweme\/v\d+\/user\/(follower|following)\/list)/i
    : (IS_INSTAGRAM
        ? /\/api\/v1\/friendships\/[^/?#]+\/(followers|following|mutual)/i
        : /(getFollowers|getFollows|followers|following)/i);
  var FOLLOW_GRAPH_KEY_RE = /^(edge_followed_by|edge_follow|xdt_api__v1__friendships|mutual_followers|userList|followers|follows)/i;
  var IGNORE_TEXT = /^(フォロー|フォロー中|フォローバック|フォローする|友達|削除|メッセージ|リクエスト済み|ブロック|制限する|親しい友達|共通|認証済み|新しいフォロワー|すべて見る|おすすめ|購読|相互|片思い|フォロワー|Follow|Following|Follow Back|Friends|Remove|Message|Requested|Verified|New|See All|Suggested|Subscriptions|•|・|\s*)$/i;
  var IGNORE_SUB = /(がフォロー中|Followed by|フォロワー\s*[\d,.万億kKmM]+|フォロー中\s*[\d,.万億kKmM]+|F[\d,.万億kKmM]+\/FW[\d,.万億kKmM]+|件の投稿|Followers\s*[\d,.kKmM]+|⇄\s*相互|→\s*片思い(?:\s*\d+(?:分|時間))?|←\s*フォロワー)/i;
  var FOLLOW_HEADER = /^(?:[\d,.万億kKmM]+\s*(?:人|人の)?\s*)?(フォロワー|フォロー中|共通のフォロワー|友達|Followers|Following|Follows|Mutual|Mutual followers|Friends|アカウント|ユーザー|People|Accounts)(?:\s*[\d,.万億kKmM人件]+)?$/i;
  var NON_FOLLOW_TAB = /^(おすすめ|Suggested|投稿|Posts|メディア|Media|いいね|Likes)$/i;
  var AVATAR_SIZE = 320;
  var MIN_VISIBLE_MATCHES = 12;
  var PULSE_COOLDOWN_MS = 850;
  var MAX_EMPTY_PULSES = 5;

  var judged = new Map();
  var apiUsers = new Map();
  var pendingQueue = new Map();
  var inflight = new Set();
  var failCounts = new Map();
  var hookedImages = new WeakSet();
  var pendingRequests = new Map();
  var reqSeq = 0;
  var configEpoch = 0;

  var avatarCanvas = null;
  var avatarCtx = null;
  var enabled = false;
  var currentCategory = '女の子';
  var timer = null;
  var cooldownTimer = null;
  var pumping = false;
  var observer = null;
  var lastReportedKey = '';

  var activeContextKey = '';
  var seenInContext = new Set();
  var apiBatchSeq = 0;
  var apiHasMore = null;
  var reachedEnd = false;
  var emptyPulseCount = 0;
  var pulseInProgress = false;
  var autoFetching = false;
  var lastPulseAt = 0;
  var lastUserScrollAt = 0;

  function sendToHost(type, payload) {
    try {
      var poster = __omniPostMessage || (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function' ? window.chrome.webview.postMessage.bind(window.chrome.webview) : null);
      if (poster) {
        var msg = Object.assign({ token: __OMNI_TOKEN__, type: type }, payload || {});
        poster(JSON.stringify(msg));
        return true;
      }
      if (window.OmniFollowBridge) {
        if (type === 'omnisns:jev-get-config' && typeof window.OmniFollowBridge.onJevGetConfig === 'function') {
          window.OmniFollowBridge.onJevGetConfig();
          return true;
        }
        if (type === 'omnisns:jev-check' && typeof window.OmniFollowBridge.onJevCheckAccounts === 'function') {
          window.OmniFollowBridge.onJevCheckAccounts(String(payload.reqId || ''), JSON.stringify(payload.candidates || []));
          return true;
        }
        if (type === 'omnisns:jev-state' && typeof window.OmniFollowBridge.onJevState === 'function') {
          window.OmniFollowBridge.onJevState(!!payload.active, payload.matched | 0, payload.hidden | 0, !!payload.autoFetching);
          return true;
        }
      }
    } catch (_) {}
    return false;
  }

  function hasHostBridge() {
    return !!(
      (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function') ||
      (window.OmniFollowBridge && typeof window.OmniFollowBridge.onJevCheckAccounts === 'function')
    );
  }

  function resetPaginationState(nextKey) {
    activeContextKey = nextKey || '';
    seenInContext.clear();
    apiHasMore = null;
    reachedEnd = false;
    emptyPulseCount = 0;
    pulseInProgress = false;
    autoFetching = false;
    if (cooldownTimer) {
      clearTimeout(cooldownTimer);
      cooldownTimer = null;
    }
  }

  function ensureStyle() {
    var target = document.head || document.documentElement;
    if (!target || document.getElementById('omni-jev-style')) return;
    var style = document.createElement('style');
    style.id = 'omni-jev-style';
    style.textContent =
      'html.omni-jev-active [data-omni-jev-match="0"],\n' +
      'html.omni-jev-active [data-omni-jev-pending="1"] {\n' +
      '  display: none !important;\n' +
      '}\n' +
      'html.omni-jev-active [data-omni-jev-match="0"][data-omni-jev-tail-probe="1"] {\n' +
      '  display: block !important;\n' +
      '  height: 1px !important;\n' +
      '  min-height: 1px !important;\n' +
      '  max-height: 1px !important;\n' +
      '  overflow: hidden !important;\n' +
      '  opacity: 0 !important;\n' +
      '  pointer-events: none !important;\n' +
      '  margin: 0 !important;\n' +
      '  padding: 0 !important;\n' +
      '  border: 0 !important;\n' +
      '}';
    target.appendChild(style);
  }

  function applyRootClass() {
    if (enabled) ensureStyle();
    if (document.documentElement) {
      document.documentElement.classList.toggle('omni-jev-active', !!enabled);
    }
  }

  function userLinkSelector() {
    if (IS_TIKTOK || IS_THREADS) return 'a[href*="/@"]';
    if (IS_BLUESKY) return 'a[href*="/profile/"]';
    if (IS_INSTAGRAM || IS_X) return 'a[href^="/"]';
    return 'a[href]';
  }

  function parseUsernameHref(href) {
    if (!href) return null;
    var p = href.trim();
    if (/^https?:\/\//i.test(p)) {
      try {
        var uo = new URL(p);
        if (uo.hostname.toLowerCase() !== host && !uo.hostname.toLowerCase().endsWith('.' + host.replace(/^www\./, ''))) {
          return null;
        }
        p = uo.pathname + uo.search;
      } catch (_) {
        return null;
      }
    }
    var m;
    if (IS_TIKTOK || IS_THREADS) {
      m = /^\/@([A-Za-z0-9._-]{1,40})\/?(?:\?.*)?$/.exec(p);
      if (!m) return null;
      if (RESERVED.has(m[1].toLowerCase())) return null;
      return m[1];
    }
    if (IS_BLUESKY) {
      m = /^\/profile\/([A-Za-z0-9._:-]{2,64})\/?(?:\?.*)?$/.exec(p);
      if (!m) return null;
      if (RESERVED.has(m[1].toLowerCase())) return null;
      return m[1];
    }
    if (IS_INSTAGRAM || IS_X) {
      m = /^\/([A-Za-z0-9._]{1,32})\/?(?:\?.*)?$/.exec(p);
      if (!m) return null;
      if (RESERVED.has(m[1].toLowerCase())) return null;
      return m[1];
    }
    // 汎用 SNS（/@user, /@user@host, /users/user, /u/user, /user）
    m = /^\/(?:@|users\/|u\/|profile\/)?([A-Za-z0-9._@:-]{2,64})\/?(?:\?.*)?$/.exec(p);
    if (!m) return null;
    var clean = m[1].replace(/^@+/, '');
    if (!clean || RESERVED.has(clean.toLowerCase()) || !USERNAME_RE.test(clean.replace(/@/g, '_'))) return null;
    return clean;
  }

  function enqueueCandidate(u, key, n, bio, img, b64, fmt) {
    if (!u || !key) return;
    var apiEntry = apiUsers.get(key);
    var mergedName = n || (apiEntry ? apiEntry.n : '') || '';
    var mergedBio = bio || (apiEntry ? apiEntry.bio : '') || '';
    var mergedImg = img || (apiEntry ? apiEntry.img : '') || '';
    var hasImg = !!(mergedImg || b64);
    var cached = judged.get(key);
    if (cached !== undefined && (cached.hasImg || !hasImg)) return;
    if (inflight.has(key)) return;
    if ((failCounts.get(key) || 0) >= 3) return;

    var existing = pendingQueue.get(key);
    if (existing) {
      if (!existing.n && mergedName) existing.n = mergedName;
      if (!existing.bio && mergedBio) existing.bio = mergedBio;
      if (!existing.img && mergedImg) existing.img = mergedImg;
      if (!existing.b64 && b64) {
        existing.b64 = b64;
        existing.fmt = fmt;
      }
      return;
    }
    pendingQueue.set(key, {
      u: u,
      key: key,
      n: mergedName,
      bio: mergedBio,
      img: mergedImg,
      b64: b64 || '',
      fmt: fmt || ''
    });
  }

  function pickTikTokAvatarUrl(v) {
    if (typeof v === 'string') return v;
    if (v && typeof v === 'object') {
      if (Array.isArray(v.url_list) && typeof v.url_list[0] === 'string') return v.url_list[0];
      if (Array.isArray(v.urlList) && typeof v.urlList[0] === 'string') return v.urlList[0];
    }
    return '';
  }

  function rememberApiUser(u, fullName, bio, picUrl, foundByKey) {
    var uLower = u.toLowerCase();
    var prev = apiUsers.get(uLower);
    var entry = {
      u: u,
      key: uLower,
      n: fullName || (prev ? prev.n : ''),
      bio: bio || (prev ? prev.bio : ''),
      img: picUrl || (prev ? prev.img : '')
    };
    apiUsers.set(uLower, entry);
    if (apiUsers.size > 4000) {
      var oldest = apiUsers.keys().next().value;
      apiUsers.delete(oldest);
    }
    foundByKey.set(uLower, entry);
  }

  function inspectApiObject(rootObj, reqUrl) {
    if (!enabled || !rootObj || typeof rootObj !== 'object') return;
    var foundByKey = new Map();
    var hasFollowGraphKey = false;
    var detectedMore = null;
    var visited = 0;

    function walk(node, depth) {
      if (!node || typeof node !== 'object' || depth > 12 || visited > 3500) return;
      visited++;
      if (Array.isArray(node)) {
        for (var i = 0; i < node.length; i++) walk(node[i], depth + 1);
        return;
      }

      if (IS_INSTAGRAM) {
        if (Array.isArray(node.users) && ('next_max_id' in node || 'has_more' in node || 'big_list' in node)) {
          detectedMore = Boolean(node.next_max_id) || node.has_more === true;
        }
        if (node.page_info && typeof node.page_info === 'object' &&
            typeof node.page_info.has_next_page === 'boolean' && Array.isArray(node.edges)) {
          detectedMore = node.page_info.has_next_page;
        }
        if (typeof node.username === 'string') {
          var u = node.username.trim();
          var uLower = u.toLowerCase();
          if (USERNAME_RE.test(u) && !RESERVED.has(uLower) &&
              ('profile_pic_url' in node || 'full_name' in node || 'pk' in node || 'hd_profile_pic_url_info' in node)) {
            var fullName = typeof node.full_name === 'string' ? node.full_name.trim() : '';
            var bio = typeof node.biography === 'string' ? node.biography.trim() : '';
            var picUrl = (typeof node.profile_pic_url === 'string' && node.profile_pic_url) ||
              (node.hd_profile_pic_url_info && typeof node.hd_profile_pic_url_info.url === 'string' && node.hd_profile_pic_url_info.url) || '';
            rememberApiUser(u, fullName, bio, picUrl, foundByKey);
          }
        }
      } else if (IS_TIKTOK) {
        if (Array.isArray(node.userList) || Array.isArray(node.followers) || Array.isArray(node.followings)) {
          if (typeof node.hasMore === 'boolean') detectedMore = node.hasMore;
          else if (typeof node.has_more === 'boolean') detectedMore = node.has_more;
          else if (typeof node.minCursor === 'number') detectedMore = node.minCursor > 0;
        }
        var ttRawId = typeof node.uniqueId === 'string'
          ? node.uniqueId
          : (typeof node.unique_id === 'string' ? node.unique_id : '');
        if (ttRawId) {
          var tu = ttRawId.trim().replace(/^@/, '');
          var tuLower = tu.toLowerCase();
          if (USERNAME_RE.test(tu) && !RESERVED.has(tuLower) &&
              ('nickname' in node || 'avatarThumb' in node || 'avatarMedium' in node || 'avatarLarger' in node || 'avatar_thumb' in node)) {
            var nick = typeof node.nickname === 'string' ? node.nickname.trim() : '';
            var sig = typeof node.signature === 'string' ? node.signature.trim() : '';
            var tPic = pickTikTokAvatarUrl(node.avatarMedium) ||
              pickTikTokAvatarUrl(node.avatarThumb) ||
              pickTikTokAvatarUrl(node.avatarLarger) ||
              pickTikTokAvatarUrl(node.avatar_medium) ||
              pickTikTokAvatarUrl(node.avatar_thumb);
            rememberApiUser(tu, nick, sig, tPic, foundByKey);
          }
        }
      } else if (IS_BLUESKY) {
        if (typeof node.handle === 'string' && ('displayName' in node || 'avatar' in node || 'description' in node)) {
          var bh = node.handle.trim();
          if (bh && !RESERVED.has(bh.toLowerCase())) {
            var bn = typeof node.displayName === 'string' ? node.displayName.trim() : '';
            var bd = typeof node.description === 'string' ? node.description.trim() : '';
            var bp = typeof node.avatar === 'string' ? node.avatar.trim() : '';
            rememberApiUser(bh, bn, bd, bp, foundByKey);
          }
        }
      }

      var keys = Object.keys(node);
      for (var kIdx = 0; kIdx < keys.length; kIdx++) {
        var k = keys[kIdx];
        if (FOLLOW_GRAPH_KEY_RE.test(k)) hasFollowGraphKey = true;
        if (k === 'extensions') continue;
        walk(node[k], depth + 1);
      }
    }

    walk(rootObj, 0);
    var ctxNow = findFollowListContext();
    var isFollowApi = (FRIENDSHIPS_LIST_RE.test(reqUrl) && (!IS_TIKTOK || !!ctxNow || /scene=(21|67)\b/.test(reqUrl))) ||
      (hasFollowGraphKey && !!ctxNow);
    if (isFollowApi) {
      apiBatchSeq++;
      if (detectedMore !== null) {
        apiHasMore = detectedMore;
        if (!detectedMore) {
          reachedEnd = true;
          autoFetching = false;
        } else {
          reachedEnd = false;
          emptyPulseCount = 0;
        }
      } else if (foundByKey.size > 0) {
        reachedEnd = false;
        emptyPulseCount = 0;
      }

      if (enabled && foundByKey.size > 0 && ctxNow) {
        foundByKey.forEach(function(usr) {
          if (ctxNow.owner && usr.key === ctxNow.owner) return;
          seenInContext.add(usr.key);
          enqueueCandidate(usr.u, usr.key, usr.n, usr.bio, usr.img, '', '');
        });
        pumpQueue();
      }
    }
    if (foundByKey.size > 0 || isFollowApi) {
      scheduleScan(16);
    }
  }

  function inspectRawJson(raw, reqUrl) {
    if (!enabled || !raw || typeof raw !== 'string') return;
    var cleaned = raw.replace(/^\s*for\s*\(\s*;\s*;\s*\)\s*;?\s*/, '');
    if (!cleaned || (cleaned[0] !== '{' && cleaned[0] !== '[')) return;
    try {
      inspectApiObject(JSON.parse(cleaned), reqUrl);
    } catch (_) {}
  }

  function hookNetwork() {
    try {
      if (typeof window.fetch === 'function' && !window.fetch.__omniJevHooked) {
        var origFetch = window.fetch;
        var wrappedFetch = function(input) {
          var p = origFetch.apply(this, arguments);
          if (!enabled) return p;
          var reqUrl = '';
          try {
            reqUrl = typeof input === 'string' ? input : ((input && input.url) || String(input || ''));
          } catch (_) {}
          if (API_URL_RE.test(reqUrl) && p && typeof p.then === 'function') {
            p.then(function(res) {
              try {
                if (!enabled || !res || typeof res.clone !== 'function') return;
                var ct = (res.headers && res.headers.get && res.headers.get('content-type')) || '';
                if (ct && !/json|javascript|text/i.test(ct)) return;
                res.clone().text().then(function(txt) { inspectRawJson(txt, reqUrl); }).catch(function() {});
              } catch (_) {}
            }).catch(function() {});
          }
          return p;
        };
        wrappedFetch.__omniJevHooked = true;
        window.fetch = wrappedFetch;
      }
    } catch (_) {}

    try {
      if (typeof XMLHttpRequest !== 'undefined' && XMLHttpRequest.prototype && !XMLHttpRequest.prototype.__omniJevHooked) {
        var origOpen = XMLHttpRequest.prototype.open;
        var origSend = XMLHttpRequest.prototype.send;
        XMLHttpRequest.prototype.open = function(method, url) {
          try { this.__omniJevReqUrl = typeof url === 'string' ? url : String(url || ''); } catch (_) {}
          return origOpen.apply(this, arguments);
        };
        XMLHttpRequest.prototype.send = function() {
          try {
            if (enabled) {
              var reqUrl = this.__omniJevReqUrl || '';
              if (API_URL_RE.test(reqUrl)) {
                this.addEventListener('load', function() {
                  try {
                    if (!enabled) return;
                    var rt = this.responseType;
                    if (!rt || rt === 'text') {
                      inspectRawJson(this.responseText, reqUrl);
                    } else if (rt === 'json' && this.response) {
                      inspectApiObject(this.response, reqUrl);
                    }
                  } catch (_) {}
                });
              }
            }
          } catch (_) {}
          return origSend.apply(this, arguments);
        };
        XMLHttpRequest.prototype.__omniJevHooked = true;
      }
    } catch (_) {}
  }

  function findFollowHeaderText(root, rootRect, maxOffsetY, maxLen) {
    var matched = '';
    var semantic = root.querySelectorAll('[role="tab"], h1, h2, h3, [role="heading"], header');
    for (var si = 0; si < semantic.length; si++) {
      var sh = semantic[si];
      if (sh.children.length > 2) continue;
      var st = (sh.textContent || '').replace(/\s+/g, ' ').trim();
      if (!st || st.length > maxLen || !FOLLOW_HEADER.test(st)) continue;
      var shr = sh.getBoundingClientRect();
      if (shr.top - rootRect.top > maxOffsetY) continue;
      matched = st;
      if (sh.getAttribute('aria-selected') === 'true' || sh.tagName === 'H1' || sh.tagName === 'H2' || sh.getAttribute('role') === 'heading') {
        return matched;
      }
    }
    if (matched) return matched;
    var fallbackNodes = root.querySelectorAll('div, span');
    var limit = Math.min(fallbackNodes.length, 80);
    for (var fi = 0; fi < limit; fi++) {
      var fh = fallbackNodes[fi];
      if (fh.children.length > 2) continue;
      var ft = (fh.textContent || '').replace(/\s+/g, ' ').trim();
      if (!ft || ft.length > maxLen || !FOLLOW_HEADER.test(ft)) continue;
      var fhr = fh.getBoundingClientRect();
      if (fhr.top - rootRect.top > maxOffsetY) continue;
      return ft;
    }
    return '';
  }

  function findFollowListContext() {
    if (!document.body) return null;
    var pathname = location.pathname || '';

    if (IS_TIKTOK) {
      var ttListPath = /^\/@([^/?#]+)\/(followers|following)(\/|$)/i.exec(pathname);
      var ttProfilePath = /^\/@([A-Za-z0-9._]{1,32})\/?$/i.exec(pathname);
      var profileOwner = ttListPath
        ? ttListPath[1].toLowerCase()
        : (ttProfilePath ? ttProfilePath[1].toLowerCase() : null);

      var modalCandidates = Array.prototype.slice.call(document.querySelectorAll(
        '[data-e2e="follow-info-popup"], [role="dialog"], [aria-modal="true"], #tux-portal-container > div'
      )).filter(function(d) {
        if (d.closest('nav, header')) return false;
        var r = d.getBoundingClientRect();
        return r.width > 160 && r.height > 160;
      });

      for (var i = modalCandidates.length - 1; i >= 0; i--) {
        var d = modalCandidates[i];
        var dRect = d.getBoundingClientRect();
        var tabs = Array.prototype.slice.call(d.querySelectorAll('[role="tab"]'));
        var activeTab = tabs.find(function(t) { return t.getAttribute('aria-selected') === 'true'; });
        if (activeTab && NON_FOLLOW_TAB.test((activeTab.textContent || '').trim())) continue;
        var matchedHeader = findFollowHeaderText(d, dRect, 150, 36);
        var isExplicitPopup = d.getAttribute('data-e2e') === 'follow-info-popup' ||
          !!d.querySelector('[data-e2e="follow-info-popup"], [data-e2e*="follow-info-item"]');
        if (matchedHeader || isExplicitPopup) {
          return { root: d, owner: profileOwner, isDialog: true, key: 'ttdlg:' + pathname + ':' + (matchedHeader || 'popup') };
        }
      }
      if (ttListPath) {
        return { root: document.querySelector('main') || document.body, owner: profileOwner, isDialog: false, key: 'ttpage:' + pathname };
      }
      return null;
    }

    if (IS_INSTAGRAM) {
      var pathMatch = /^\/([^/]+)\/(followers|following|mutual_followers)(\/|$)/i.exec(pathname);
      var pathOwner = pathMatch && !RESERVED.has(pathMatch[1].toLowerCase()) ? pathMatch[1].toLowerCase() : null;

      var dialogs = Array.prototype.slice.call(document.querySelectorAll('[role="dialog"]')).filter(function(el) {
        var r = el.getBoundingClientRect();
        return r.width > 140 && r.height > 140;
      });
      for (var di = dialogs.length - 1; di >= 0; di--) {
        var dlg = dialogs[di];
        var dlgRect = dlg.getBoundingClientRect();
        var dlgMatched = findFollowHeaderText(dlg, dlgRect, 130, 30);
        if (dlgMatched || pathOwner) {
          return { root: dlg, owner: pathOwner, isDialog: true, key: 'igdlg:' + pathname + ':' + dlgMatched };
        }
      }
      if (pathOwner) {
        return { root: document.querySelector('main') || document.body, owner: pathOwner, isDialog: false, key: 'igpage:' + pathname };
      }
      return null;
    }

    if (IS_THREADS) {
      var thMatch = /^\/@?([^/]+)\/(followers|following)(\/|$)/i.exec(pathname);
      var thOwner = thMatch ? thMatch[1].toLowerCase() : null;
      var thDialogs = Array.prototype.slice.call(document.querySelectorAll('[role="dialog"]')).filter(function(el) {
        var r = el.getBoundingClientRect();
        return r.width > 160 && r.height > 160;
      });
      for (var ti = thDialogs.length - 1; ti >= 0; ti--) {
        var td = thDialogs[ti];
        if (td.querySelectorAll('a[href*="/@"]').length >= 2) {
          return { root: td, owner: thOwner, isDialog: true, key: 'thdlg:' + pathname };
        }
      }
      if (thOwner) {
        return { root: document.querySelector('main') || document.body, owner: thOwner, isDialog: false, key: 'thpage:' + pathname };
      }
      return null;
    }

    if (IS_BLUESKY) {
      var bsMatch = /^\/profile\/([^/]+)\/(followers|follows|known-followers)(\/|$)/i.exec(pathname);
      if (bsMatch || /^\/search/i.test(pathname)) {
        var bsOwner = bsMatch ? bsMatch[1].toLowerCase() : null;
        return { root: document.querySelector('main') || document.body, owner: bsOwner, isDialog: false, key: 'bspage:' + pathname + location.search };
      }
      return null;
    }

    if (IS_X) {
      var xMatch = /^\/([^/]+)\/(followers|following|verified_followers|followers_you_follow)(\/|$)/i.exec(pathname);
      if (xMatch || (/^\/search/i.test(pathname) && /f=user/i.test(location.search || ''))) {
        var xOwner = xMatch && !RESERVED.has(xMatch[1].toLowerCase()) ? xMatch[1].toLowerCase() : null;
        return { root: document.querySelector('main') || document.body, owner: xOwner, isDialog: false, key: 'xpage:' + pathname + location.search };
      }
      return null;
    }

    // 汎用 SNS（Facebook / Mastodon / Misskey / mixi2 / Reddit / note 等）
    var genDialogs = Array.prototype.slice.call(document.querySelectorAll('[role="dialog"]')).filter(function(el) {
      var r = el.getBoundingClientRect();
      return r.width > 160 && r.height > 160 && el.querySelectorAll('[data-omni-ff-row]').length >= 2;
    });
    if (genDialogs.length > 0) {
      return { root: genDialogs[genDialogs.length - 1], owner: null, isDialog: true, key: 'gendlg:' + pathname };
    }
    if (/(followers|following|follows|friends|members|people|users|search)/i.test(pathname + location.search)) {
      var mainEl = document.querySelector('main') || document.body;
      if (mainEl && mainEl.querySelectorAll('[data-omni-ff-row], ' + userLinkSelector()).length >= 2) {
        return { root: mainEl, owner: null, isDialog: false, key: 'genpage:' + pathname + location.search };
      }
    }
    return null;
  }

  function isSubtitleLink(a) {
    if (a.querySelector('img, canvas, svg')) return false;
    var span = a.closest('span');
    if (!span || span.querySelector('div')) return false;
    var sr = span.getBoundingClientRect();
    if (sr.height > 32) return false;
    var txt = (span.textContent || '').replace(/\s+/g, ' ').trim();
    return txt.length <= 90 && /^(Followed by\s+|.+がフォロー中)/i.test(txt);
  }

  function isPrimaryUserLink(a, otherLower) {
    if (isSubtitleLink(a)) return false;
    if (IS_TIKTOK || IS_THREADS || IS_BLUESKY) return true;
    if (a.querySelector('img, canvas, svg')) return true;
    var t = (a.textContent || '').trim().toLowerCase().replace(/^@/, '');
    return t === otherLower || t.indexOf(otherLower + '\n') === 0 || t.indexOf(otherLower + ' ') === 0;
  }

  function isScrollableBox(el) {
    if (!el || el === document.body || el === document.documentElement) return true;
    try {
      var oy = getComputedStyle(el).overflowY;
      return oy === 'auto' || oy === 'scroll' || oy === 'overlay';
    } catch (_) {
      return false;
    }
  }

  function clearRowAttrs(el) {
    el.removeAttribute('data-omni-jev-row');
    el.removeAttribute('data-omni-jev-match');
    el.removeAttribute('data-omni-jev-pending');
    el.removeAttribute('data-omni-jev-tail-probe');
  }

  function reconcileMarkedRows(ctx) {
    var sel = userLinkSelector();
    var markedList = ctx.root.querySelectorAll('[data-omni-jev-row]');
    for (var i = 0; i < markedList.length; i++) {
      var el = markedList[i];
      var prevUser = el.getAttribute('data-omni-jev-row') || '';
      var ffAttr = (el.getAttribute('data-omni-ff-row') || '').toLowerCase();
      if (ffAttr && ffAttr === prevUser) continue;
      var rowLinks = el.querySelectorAll(sel);
      var usersInRow = new Set();
      for (var j = 0; j < rowLinks.length; j++) {
        var a = rowLinks[j];
        if (isSubtitleLink(a)) continue;
        var u = parseUsernameHref(a.getAttribute('href'));
        if (!u) continue;
        var ul = u.toLowerCase();
        if (ctx.owner && ul === ctx.owner) continue;
        if (isPrimaryUserLink(a, ul)) usersInRow.add(ul);
      }
      if (usersInRow.size !== 1 || !usersInRow.has(prevUser)) {
        clearRowAttrs(el);
      }
    }
  }

  function findRowElement(links, uLower, ctx) {
    for (var i = 0; i < links.length; i++) {
      var marked = links[i].closest('[data-omni-jev-row]');
      if (marked && ctx.root.contains(marked) && marked.getAttribute('data-omni-jev-row') === uLower) {
        return marked;
      }
    }
    if (IS_X) {
      for (var xi = 0; xi < links.length; xi++) {
        var cell = links[xi].closest('[data-testid="UserCell"]');
        if (cell && ctx.root.contains(cell)) {
          cell.setAttribute('data-omni-jev-row', uLower);
          return cell;
        }
      }
    }
    // すでに OmniSNS PROFILE_STATS_JS が識別済みの行があれば最優先で使う
    for (var fi = 0; fi < links.length; fi++) {
      var ffRow = links[fi].closest('[data-omni-ff-row]');
      if (ffRow && ctx.root.contains(ffRow) && (ffRow.getAttribute('data-omni-ff-row') || '').toLowerCase() === uLower) {
        ffRow.setAttribute('data-omni-jev-row', uLower);
        return ffRow;
      }
    }

    var anchor = links.find(function(a) { return !a.querySelector('img') && (a.textContent || '').toLowerCase().indexOf(uLower) >= 0; }) ||
      links.find(function(a) { return (a.textContent || '').toLowerCase().indexOf(uLower) >= 0; }) ||
      links[0];
    if (!anchor) return null;
    if (!ctx.isDialog && anchor.closest('header, nav')) return null;

    var anchorRect = anchor.getBoundingClientRect();
    var anchorCenterY = anchorRect.top + anchorRect.height / 2;
    var sel = userLinkSelector();

    var cur = anchor;
    var depth = 0;
    while (cur.parentElement && cur.parentElement !== ctx.root && depth < 10) {
      var parent = cur.parentElement;
      if (!ctx.isDialog && (parent.tagName === 'HEADER' || parent.tagName === 'NAV' || parent.tagName === 'MAIN')) break;
      if (parent.tagName === 'UL' || parent.tagName === 'OL') break;
      if (isScrollableBox(parent)) break;
      if (parent.querySelector('input, h1, h2, [role="heading"], [role="tablist"]')) break;

      var curH = cur.getBoundingClientRect().height;
      var parH = parent.getBoundingClientRect().height;
      if (curH >= 40 && parH > Math.max(260, curH * 1.85)) break;

      var hasOtherUser = false;
      if (parent.querySelector('[data-omni-jev-row]:not([data-omni-jev-row="' + uLower.replace(/"/g, '') + '"])')) {
        hasOtherUser = true;
      } else {
        var pLinks = parent.querySelectorAll(sel);
        for (var pi = 0; pi < pLinks.length; pi++) {
          var pa = pLinks[pi];
          if (isSubtitleLink(pa)) continue;
          var ou = parseUsernameHref(pa.getAttribute('href'));
          if (!ou) continue;
          var oLower = ou.toLowerCase();
          if (ctx.owner && oLower === ctx.owner) continue;
          if (oLower === uLower) continue;
          if (isPrimaryUserLink(pa, oLower)) {
            var pr = pa.getBoundingClientRect();
            if (pr.height === 0 || anchorRect.height === 0 || Math.abs((pr.top + pr.height / 2) - anchorCenterY) >= 30) {
              hasOtherUser = true;
              break;
            }
          }
        }
      }
      if (hasOtherUser) break;
      cur = parent;
      depth++;
    }

    var r = cur.getBoundingClientRect();
    if (r.height > 0 && (r.height < 26 || r.height > 360)) return null;
    cur.setAttribute('data-omni-jev-row', uLower);
    return cur;
  }

  function extractDisplayNameAndBio(row, uLower) {
    var apiEntry = apiUsers.get(uLower);
    var name = (IS_TIKTOK && apiEntry && apiEntry.n) ? apiEntry.n : '';
    var bio = (apiEntry && apiEntry.bio) ? apiEntry.bio : '';
    var texts = [];
    var nodes = row.querySelectorAll('span, p, div');
    for (var i = 0; i < nodes.length; i++) {
      var el = nodes[i];
      if (el.closest('button, [role="button"], .omni-ff-wrap, .omni-ff-badge')) continue;
      if (el.querySelector('span, p, div, button, a, ul')) continue;
      var t = (el.textContent || '').replace(/\s+/g, ' ').trim();
      if (!t || t.length > 160) continue;
      var tl = t.toLowerCase();
      if (tl === uLower || tl === '@' + uLower) continue;
      if (IGNORE_TEXT.test(t) || IGNORE_SUB.test(t)) continue;
      if (texts.indexOf(t) < 0) texts.push(t);
    }
    if (!name && texts.length > 0 && texts[0].length <= 60) {
      name = texts[0];
    }
    if (!bio && texts.length >= 2) {
      var extra = texts.slice(1).join(' ').trim();
      if (extra.length > 140) extra = extra.slice(0, 140);
      bio = extra;
    }
    if (!name && apiEntry && apiEntry.n) name = apiEntry.n;
    return { n: name, bio: bio };
  }

  function findAvatarImg(row, uLower) {
    var imgs = row.querySelectorAll('img');
    var fallback = null;
    for (var i = 0; i < imgs.length; i++) {
      var img = imgs[i];
      var src = img.currentSrc || img.getAttribute('src') || '';
      if (!src || src.indexOf('data:image/svg') === 0) continue;
      var w = img.naturalWidth || img.width || img.clientWidth || 0;
      var h = img.naturalHeight || img.height || img.clientHeight || 0;
      if (w > 0 && w < 22 && h > 0 && h < 22) continue;
      var alt = (img.getAttribute('alt') || '').toLowerCase();
      if (alt.indexOf('プロフィール') >= 0 || alt.indexOf('profile') >= 0 || alt.indexOf('avatar') >= 0 || alt.indexOf(uLower) >= 0) {
        return img;
      }
      if (!fallback) fallback = img;
    }
    return fallback;
  }

  function extractAvatar(row, uLower) {
    var apiEntry = apiUsers.get(uLower);
    var apiImgUrl = apiEntry ? apiEntry.img : '';
    var img = findAvatarImg(row, uLower);
    if (!img) return { url: apiImgUrl, b64: '', fmt: '' };
    var url = img.currentSrc || img.getAttribute('src') || apiImgUrl || '';
    if (!img.complete && !hookedImages.has(img)) {
      hookedImages.add(img);
      img.addEventListener('load', function() { scheduleScan(60); }, { once: true });
    }
    if (img.complete && img.naturalWidth >= 22 && img.naturalHeight >= 22) {
      try {
        if (!avatarCanvas) {
          avatarCanvas = document.createElement('canvas');
          avatarCanvas.width = AVATAR_SIZE;
          avatarCanvas.height = AVATAR_SIZE;
          avatarCtx = avatarCanvas.getContext('2d', { willReadFrequently: false });
        }
        if (avatarCtx) {
          avatarCtx.fillStyle = '#ffffff';
          avatarCtx.fillRect(0, 0, AVATAR_SIZE, AVATAR_SIZE);
          var sw = img.naturalWidth;
          var sh = img.naturalHeight;
          var scale = Math.max(AVATAR_SIZE / sw, AVATAR_SIZE / sh);
          var dw = sw * scale;
          var dh = sh * scale;
          var dx = (AVATAR_SIZE - dw) / 2;
          var dy = (AVATAR_SIZE - dh) / 2;
          avatarCtx.drawImage(img, dx, dy, dw, dh);
          var dataUrl = avatarCanvas.toDataURL('image/jpeg', 0.82);
          var comma = dataUrl.indexOf(',');
          if (comma > 0) {
            return { url: url, b64: dataUrl.slice(comma + 1), fmt: 'jpg' };
          }
        }
      } catch (_) {
        // CORS 制約時は url をホスト側へ渡して直接ダウンロード・320x320 化する
      }
    }
    return { url: url, b64: '', fmt: '' };
  }

  function applyRowJudgment(row, matched) {
    row.removeAttribute('data-omni-jev-pending');
    if (matched) {
      row.setAttribute('data-omni-jev-match', '1');
      row.removeAttribute('data-omni-jev-tail-probe');
    } else {
      row.setAttribute('data-omni-jev-match', '0');
    }
  }

  function findScrollContainer(ctx) {
    var sel = userLinkSelector();
    var candidates = [ctx.root].concat(Array.prototype.slice.call(ctx.root.querySelectorAll('div, ul')));
    var best = null;
    var bestScore = 0;
    for (var i = 0; i < candidates.length; i++) {
      var el = candidates[i];
      if (el === document.body || el === document.documentElement) continue;
      if (!isScrollableBox(el)) continue;
      var ch = el.clientHeight || 0;
      if (ch < 100) continue;
      var hasRow = !!el.querySelector('[data-omni-jev-row], ' + sel);
      var score = ch + (hasRow ? 10000 : 0);
      if (score > bestScore) {
        bestScore = score;
        best = el;
      }
    }
    if (best) return best;
    return ctx.isDialog ? ctx.root : (document.scrollingElement || document.documentElement);
  }

  function computeCounts(ctx) {
    if (!enabled || !ctx || !ctx.root) return { matched: 0, hidden: 0, domMatched: 0 };
    var domMatched = ctx.root.querySelectorAll('[data-omni-jev-match="1"]').length;
    var domHidden = ctx.root.querySelectorAll('[data-omni-jev-match="0"]').length;
    var seenMatched = 0;
    var seenHidden = 0;
    seenInContext.forEach(function(key) {
      var j = judged.get(key);
      if (!j) return;
      if (j.matched) seenMatched++;
      else seenHidden++;
    });
    return {
      matched: Math.max(domMatched, seenMatched),
      hidden: Math.max(domHidden, seenHidden),
      domMatched: domMatched
    };
  }

  function reportState(active, matched, hidden, fetching) {
    var key = active + ':' + matched + ':' + hidden + ':' + (fetching ? 1 : 0);
    if (key === lastReportedKey) return;
    lastReportedKey = key;
    sendToHost('omnisns:jev-state', {
      active: !!active,
      matched: matched | 0,
      hidden: hidden | 0,
      autoFetching: !!fetching
    });
  }

  function triggerPaginationPulse(ctx, scrollEl, matchedRows, allRows) {
    pulseInProgress = true;
    autoFetching = true;
    lastPulseAt = Date.now();
    var beforeSeen = seenInContext.size;
    var beforeSeq = apiBatchSeq;
    var counts = computeCounts(ctx);
    reportState(true, counts.matched, counts.hidden, true);

    var anchorRow = matchedRows.length > 0 ? matchedRows[matchedRows.length - 1] : allRows[0];
    var spacer = document.getElementById('omni-jev-spacer');
    if (!spacer) {
      spacer = document.createElement('div');
      spacer.id = 'omni-jev-spacer';
      spacer.setAttribute('aria-hidden', 'true');
    }
    var pushPx = Math.max(1600, (window.innerHeight || 800) * 2);
    spacer.style.cssText = 'display:block;width:1px;height:' + pushPx + 'px;flex-shrink:0;pointer-events:none;opacity:0;';

    try {
      if (anchorRow && anchorRow.parentNode) {
        anchorRow.after(spacer);
      } else {
        ctx.root.appendChild(spacer);
      }
    } catch (_) {}

    var raf = window.requestAnimationFrame || function(fn) { setTimeout(fn, 16); };
    raf(function() {
      raf(function() {
        try {
          spacer.style.height = '0px';
          var tailRows = allRows.slice(-3);
          for (var ti = 0; ti < tailRows.length; ti++) {
            if (tailRows[ti].getAttribute('data-omni-jev-match') === '0') {
              tailRows[ti].setAttribute('data-omni-jev-tail-probe', '1');
            }
          }

          var isDocScroll = scrollEl === document.scrollingElement || scrollEl === document.documentElement || scrollEl === document.body;
          if (!isDocScroll && scrollEl && matchedRows.length < MIN_VISIBLE_MATCHES) {
            var maxTop = Math.max(0, scrollEl.scrollHeight - scrollEl.clientHeight);
            if (maxTop > 0 && maxTop <= 240) {
              scrollEl.scrollTop = maxTop;
            }
          }

          if (scrollEl && scrollEl !== window) {
            scrollEl.dispatchEvent(new Event('scroll', { bubbles: true }));
          }
          ctx.root.dispatchEvent(new Event('scroll', { bubbles: true }));
          window.dispatchEvent(new Event('scroll'));

          setTimeout(function() {
            try {
              if (spacer.parentNode) spacer.parentNode.removeChild(spacer);
              for (var k = 0; k < tailRows.length; k++) tailRows[k].removeAttribute('data-omni-jev-tail-probe');
            } catch (_) {}
          }, 150);
        } catch (_) {}

        setTimeout(function() {
          pulseInProgress = false;
          var gotNewData = seenInContext.size > beforeSeen || apiBatchSeq > beforeSeq;
          if (gotNewData) {
            emptyPulseCount = 0;
          } else {
            emptyPulseCount++;
            if (emptyPulseCount >= MAX_EMPTY_PULSES) {
              reachedEnd = true;
              autoFetching = false;
            }
          }
          scheduleScan(20);
        }, 760);
      });
    });
  }

  function maybeAutoFetchNextPage(ctx) {
    if (!enabled || !ctx || !ctx.root) {
      autoFetching = false;
      return;
    }
    if (pulseInProgress) return;
    if (pendingQueue.size > 0 || inflight.size > 0) return;
    if (reachedEnd || apiHasMore === false) {
      autoFetching = false;
      return;
    }

    var allRows = Array.prototype.slice.call(ctx.root.querySelectorAll('[data-omni-jev-row]'));
    if (allRows.length === 0 && seenInContext.size === 0) return;

    var matchedRows = allRows.filter(function(r) { return r.getAttribute('data-omni-jev-match') === '1'; });
    var scrollEl = findScrollContainer(ctx);
    var isDocScroll = scrollEl === document.scrollingElement || scrollEl === document.documentElement || scrollEl === document.body;
    var viewportBottom = isDocScroll
      ? (window.innerHeight || document.documentElement.clientHeight || 700)
      : scrollEl.getBoundingClientRect().bottom;

    var needsMore = false;
    if (matchedRows.length === 0) {
      needsMore = true;
    } else {
      var lastRect = matchedRows[matchedRows.length - 1].getBoundingClientRect();
      if (viewportBottom - lastRect.bottom > -180) {
        needsMore = true;
      } else if (matchedRows.length < MIN_VISIBLE_MATCHES) {
        var viewH = isDocScroll ? viewportBottom : (scrollEl.clientHeight || 0);
        var scrollH = isDocScroll
          ? Math.max(scrollEl.scrollHeight || 0, document.body ? document.body.scrollHeight : 0)
          : (scrollEl.scrollHeight || 0);
        if (scrollH <= viewH + 100) needsMore = true;
      }
    }

    if (!needsMore) {
      autoFetching = false;
      return;
    }

    var elapsed = Date.now() - lastPulseAt;
    if (elapsed < PULSE_COOLDOWN_MS) {
      autoFetching = true;
      if (!cooldownTimer) {
        cooldownTimer = setTimeout(function() {
          cooldownTimer = null;
          scheduleScan(0);
        }, PULSE_COOLDOWN_MS - elapsed + 20);
      }
      return;
    }

    triggerPaginationPulse(ctx, scrollEl, matchedRows, allRows);
  }

  function requestCheckBatch(candidates) {
    return new Promise(function(resolve) {
      var id = 'jev_' + (++reqSeq) + '_' + Date.now();
      var done = false;
      var tmo = setTimeout(function() {
        if (done) return;
        done = true;
        pendingRequests.delete(id);
        resolve(null);
      }, 35000);
      pendingRequests.set(id, function(res) {
        if (done) return;
        done = true;
        clearTimeout(tmo);
        pendingRequests.delete(id);
        resolve(res);
      });
      if (!sendToHost('omnisns:jev-check', { reqId: id, candidates: candidates })) {
        done = true;
        clearTimeout(tmo);
        pendingRequests.delete(id);
        resolve(null);
      }
    });
  }

  window.__omniJevResolve = function(reqId, resultMap) {
    var fn = pendingRequests.get(reqId);
    if (fn) {
      fn(resultMap && typeof resultMap === 'object' ? resultMap : null);
    }
  };

  async function pumpQueue() {
    if (pumping || !enabled || pendingQueue.size === 0 || !hasHostBridge()) return;
    pumping = true;
    var myEpoch = configEpoch;
    try {
      while (enabled && myEpoch === configEpoch && pendingQueue.size > 0) {
        var batch = [];
        pendingQueue.forEach(function(item) {
          if (batch.length < 16) batch.push(item);
        });
        for (var i = 0; i < batch.length; i++) {
          pendingQueue.delete(batch[i].key);
          inflight.add(batch[i].key);
        }

        var payload = batch.map(function(x) {
          return { u: x.u, n: x.n, bio: x.bio, img: x.img, b64: x.b64, fmt: x.fmt, p: PLATFORM };
        });
        var res = await requestCheckBatch(payload);
        if (myEpoch !== configEpoch) break;

        var retryItems = [];
        for (var j = 0; j < batch.length; j++) {
          var it = batch[j];
          inflight.delete(it.key);
          if (res && typeof res === 'object' && Object.prototype.hasOwnProperty.call(res, it.u)) {
            judged.set(it.key, { matched: !!res[it.u], hasImg: !!(it.img || it.b64) });
            failCounts.delete(it.key);
          } else if (enabled) {
            var fails = (failCounts.get(it.key) || 0) + 1;
            failCounts.set(it.key, fails);
            if (fails < 3) retryItems.push(it);
          }
        }

        syncDom();

        if (retryItems.length > 0 && enabled && myEpoch === configEpoch) {
          await new Promise(function(r) { setTimeout(r, 500); });
          if (myEpoch !== configEpoch || !enabled) break;
          for (var rIdx = 0; rIdx < retryItems.length; rIdx++) {
            var ri = retryItems[rIdx];
            if (!judged.has(ri.key) && !pendingQueue.has(ri.key)) {
              pendingQueue.set(ri.key, ri);
            }
          }
        }
      }
    } finally {
      pumping = false;
      if (enabled && pendingQueue.size > 0) {
        pumpQueue();
      } else {
        syncDom();
      }
    }
  }

  function syncDom() {
    applyRootClass();
    if (!enabled) {
      reportState(false, 0, 0, false);
      return;
    }
    var ctx = findFollowListContext();
    if (!ctx || !ctx.root) {
      if (activeContextKey !== '') resetPaginationState('');
      reportState(false, 0, 0, false);
      return;
    }
    if (ctx.key !== activeContextKey) {
      resetPaginationState(ctx.key);
    }

    reconcileMarkedRows(ctx);

    var byUser = new Map();
    var anchors = ctx.root.querySelectorAll(userLinkSelector());
    for (var i = 0; i < anchors.length; i++) {
      var a = anchors[i];
      if (isSubtitleLink(a)) continue;
      var u = parseUsernameHref(a.getAttribute('href'));
      if (!u) continue;
      var uLower = u.toLowerCase();
      if (ctx.owner && uLower === ctx.owner) continue;
      var entry = byUser.get(uLower);
      if (!entry) {
        entry = { username: u, links: [] };
        byUser.set(uLower, entry);
      }
      entry.links.push(a);
    }

    // 汎用 SNS ですでに data-omni-ff-row が付いている行も補完
    var ffRows = ctx.root.querySelectorAll('[data-omni-ff-row]');
    for (var f = 0; f < ffRows.length; f++) {
      var fr = ffRows[f];
      var fh = (fr.getAttribute('data-omni-ff-row') || '').trim();
      if (!fh) continue;
      var fhLower = fh.toLowerCase();
      if (ctx.owner && fhLower === ctx.owner) continue;
      if (!byUser.has(fhLower)) {
        var rowLink = fr.querySelector('a[href]');
        if (rowLink) {
          byUser.set(fhLower, { username: fh, links: [rowLink] });
        }
      }
    }

    byUser.forEach(function(ent, uLowerKey) {
      var row = findRowElement(ent.links, uLowerKey, ctx);
      if (!row) return;
      var afEl = row.hasAttribute('data-omni-af-state') ? row : row.closest('[data-omni-af-state]');
      var afState = afEl ? afEl.getAttribute('data-omni-af-state') : '';
      if (document.documentElement && document.documentElement.classList.contains('omni-af-active') &&
          (afState === 'hide' || afState === 'pending')) {
        return;
      }
      seenInContext.add(uLowerKey);
      var cached = judged.get(uLowerKey);
      if (cached !== undefined) {
        applyRowJudgment(row, cached.matched);
        if (!cached.hasImg) {
          var av2 = extractAvatar(row, uLowerKey);
          if (av2.url || av2.b64) {
            var meta2 = extractDisplayNameAndBio(row, uLowerKey);
            enqueueCandidate(ent.username, uLowerKey, meta2.n, meta2.bio, av2.url, av2.b64, av2.fmt);
          }
        }
      } else {
        var meta = extractDisplayNameAndBio(row, uLowerKey);
        var av = extractAvatar(row, uLowerKey);
        row.setAttribute('data-omni-jev-pending', '1');
        enqueueCandidate(ent.username, uLowerKey, meta.n, meta.bio, av.url, av.b64, av.fmt);
      }
    });

    if (pendingQueue.size > 0) {
      pumpQueue();
    } else {
      maybeAutoFetchNextPage(ctx);
    }

    var counts = computeCounts(ctx);
    reportState(true, counts.matched, counts.hidden, autoFetching);
  }

  function scheduleScan(delay) {
    if (!enabled) return;
    if (timer) clearTimeout(timer);
    timer = setTimeout(function() {
      timer = null;
      syncDom();
    }, delay);
  }

  function startObserver() {
    if (observer || !document.documentElement) return;
    observer = new MutationObserver(function() {
      if (enabled) scheduleScan(24);
    });
    observer.observe(document.documentElement, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ['href', 'src', 'aria-selected']
    });
  }

  function stopObserver() {
    if (observer) {
      observer.disconnect();
      observer = null;
    }
    if (timer) {
      clearTimeout(timer);
      timer = null;
    }
  }

  function cancelPendingRequests() {
    var resolvers = [];
    pendingRequests.forEach(function(fn) { resolvers.push(fn); });
    pendingRequests.clear();
    for (var i = 0; i < resolvers.length; i++) {
      try { resolvers[i](null); } catch (_) {}
    }
  }

  window.__omniJevApplyConfig = function(cfg) {
    if (!cfg || typeof cfg !== 'object') return;
    var prevEnabled = enabled;
    var nextEnabled = !!cfg.enabled;
    var nextCat = typeof cfg.category === 'string' && cfg.category.trim() ? cfg.category.trim() : currentCategory;
    var resetJudged = !!cfg.resetJudged || (nextCat !== currentCategory);

    enabled = nextEnabled;
    currentCategory = nextCat;
    failCounts.clear();

    if (resetJudged) {
      configEpoch++;
      judged.clear();
      pendingQueue.clear();
      inflight.clear();
      cancelPendingRequests();
      resetPaginationState('');
      document.querySelectorAll('[data-omni-jev-match],[data-omni-jev-pending],[data-omni-jev-tail-probe]')
        .forEach(function(el) {
          el.removeAttribute('data-omni-jev-match');
          el.removeAttribute('data-omni-jev-pending');
          el.removeAttribute('data-omni-jev-tail-probe');
        });
    } else if (!enabled) {
      configEpoch++;
      pendingQueue.clear();
      inflight.clear();
      cancelPendingRequests();
      autoFetching = false;
      document.querySelectorAll('[data-omni-jev-pending],[data-omni-jev-tail-probe]')
        .forEach(function(el) {
          el.removeAttribute('data-omni-jev-pending');
          el.removeAttribute('data-omni-jev-tail-probe');
        });
    } else if (!prevEnabled && enabled) {
      reachedEnd = false;
      emptyPulseCount = 0;
    }

    applyRootClass();
    if (enabled) {
      startObserver();
      scheduleScan(0);
    } else {
      stopObserver();
      reportState(false, 0, 0, false);
    }
  };

  hookNetwork();
  window.addEventListener('omnisns:af-updated', function() { if (enabled) scheduleScan(30); });
  window.addEventListener('popstate', function() { if (enabled) scheduleScan(30); });
  window.addEventListener('scroll', function(ev) {
    if (!enabled) return;
    var now = Date.now();
    if (ev && ev.isTrusted && reachedEnd && apiHasMore !== false &&
        now - lastPulseAt > 1500 && now - lastUserScrollAt > 800) {
      reachedEnd = false;
      emptyPulseCount = Math.max(0, MAX_EMPTY_PULSES - 2);
    }
    if (!ev || ev.isTrusted) lastUserScrollAt = now;
    scheduleScan(24);
  }, { capture: true, passive: true });

  function requestInitialConfig() {
    sendToHost('omnisns:jev-get-config', {});
  }
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', requestInitialConfig, { once: true });
  } else {
    requestInitialConfig();
  }
})();"#;

fn read_nav_snapshot(wv: &ICoreWebView2) -> (String, bool, bool) {
    unsafe {
        let mut src = PWSTR::null();
        let url = if wv.Source(&mut src).is_ok() {
            take_pwstr(src)
        } else {
            String::new()
        };
        let mut back: BOOL = FALSE;
        let mut fwd: BOOL = FALSE;
        let _ = wv.CanGoBack(&mut back);
        let _ = wv.CanGoForward(&mut fwd);
        (url, back.as_bool(), fwd.as_bool())
    }
}

fn format_web_error_status(status: COREWEBVIEW2_WEB_ERROR_STATUS) -> &'static str {
    match status {
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT => {
            "ERR_CERT_COMMON_NAME_INVALID"
        }
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED => "ERR_CERT_DATE_INVALID",
        COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS => {
            "ERR_BAD_SSL_CLIENT_AUTH_CERT"
        }
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED => "ERR_CERT_REVOKED",
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID => "ERR_CERT_INVALID",
        COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE => "ERR_ADDRESS_UNREACHABLE",
        COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT => "ERR_TIMED_OUT",
        COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE => {
            "ERR_INVALID_HTTP_RESPONSE"
        }
        COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED => "ERR_CONNECTION_ABORTED",
        COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET => "ERR_CONNECTION_RESET",
        COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED => "ERR_INTERNET_DISCONNECTED",
        COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT => "ERR_CONNECTION_REFUSED",
        COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED => "ERR_NAME_NOT_RESOLVED",
        COREWEBVIEW2_WEB_ERROR_STATUS_REDIRECT_FAILED => "ERR_TOO_MANY_REDIRECTS",
        COREWEBVIEW2_WEB_ERROR_STATUS_UNEXPECTED_ERROR => "ERR_UNEXPECTED",
        COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED => {
            "ERR_AUTH_REQUIRED"
        }
        COREWEBVIEW2_WEB_ERROR_STATUS_VALID_PROXY_AUTHENTICATION_REQUIRED => {
            "ERR_PROXY_AUTH_REQUIRED"
        }
        _ => "ERR_FAILED",
    }
}

#[derive(serde::Deserialize)]
struct InboundWebMessage {
    token: String,
    #[serde(rename = "type")]
    msg_type: String,
    #[serde(default)]
    handle: Option<String>,
    #[serde(default)]
    following: Option<u64>,
    #[serde(default)]
    followers: Option<u64>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    activate: Option<bool>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default, rename = "unreadOverride")]
    unread_override: Option<u64>,
    #[serde(default)]
    cleared: Option<bool>,
    #[serde(default, rename = "rawUnread")]
    raw_unread: Option<u64>,
}

/// SNSタブ子WebView2へネイティブイベントハンドラ（ナビゲーション・ファビコン・ミュート・ショートカット等）を接続する。
pub fn attach_tab_handlers(
    controller: &ICoreWebView2Controller,
    initial_muted: bool,
    initial_zoom: f64,
    initial_ua: &str,
    bridge_token: String,
    instance_home_url: String,
    initial_navigate_url: Option<String>,
    callbacks: TabWebviewCallbacks,
) {
    unsafe {
        let _ = controller.SetZoomFactor(initial_zoom);

        let Ok(wv) = controller.CoreWebView2() else {
            return;
        };

        if let Ok(settings) = wv.Settings() {
            let _ = settings.SetAreDevToolsEnabled(true);
            let _ = settings.SetAreDefaultContextMenusEnabled(true);
            let _ = settings.SetAreDefaultScriptDialogsEnabled(true);
            let _ = settings.SetIsStatusBarEnabled(false);
            let _ = settings.SetIsWebMessageEnabled(true);
            if let Ok(settings2) = settings.cast::<ICoreWebView2Settings2>() {
                let ua_h = HSTRING::from(initial_ua);
                let _ = settings2.SetUserAgent(&ua_h);
            }
        }

        // WebMessage でフォロー/アンフォロー検知・ログインアカウントID＆実フォロー数・長押し新規タブ・Jev フィルタを受信する。
        // Per-WebView 秘密トークン + args.Source()/wv.Source() 同一オリジン検証 + レート制限を強制し、
        // 任意ページ・iframe・広告スクリプトからのメッセージ偽装や DoS を防ぐ。
        {
            let cb_follow = callbacks.on_follow_detected.clone();
            let cb_unfollow = callbacks.on_unfollow_detected.clone();
            let cb_identity = callbacks.on_account_identity.clone();
            let cb_open_new_tab = callbacks.on_open_new_tab.clone();
            let cb_jev = callbacks.on_jev_message.clone();
            let cb_af = callbacks.on_account_filter_message.clone();
            let cb_fh = callbacks.on_follow_history_message.clone();
            let cb_title_sync = callbacks.on_title_sync.clone();
            let expected_token = bridge_token;
            let home_url_for_msg = instance_home_url;
            let rate_state = std::sync::Mutex::new((std::time::Instant::now(), 0u32));
            let mut token = Default::default();
            let _ = wv.add_WebMessageReceived(
                &WebMessageReceivedEventHandler::create(Box::new(move |sender, args| {
                    let (Some(wv), Some(args)) = (sender, args) else {
                        return Ok(());
                    };
                    if expected_token.is_empty() {
                        return Ok(());
                    }

                    // レート制限（1秒あたり最大60メッセージ）
                    if let Ok(mut rl) = rate_state.lock() {
                        if rl.0.elapsed() >= std::time::Duration::from_secs(1) {
                            rl.0 = std::time::Instant::now();
                            rl.1 = 1;
                        } else {
                            rl.1 = rl.1.saturating_add(1);
                            if rl.1 > 60 {
                                return Ok(());
                            }
                        }
                    }

                    // 送信元 URL とトップレベル URL の一致・http(s) スキームを検証
                    let mut src_pw = PWSTR::null();
                    if args.Source(&mut src_pw).is_err() {
                        return Ok(());
                    }
                    let msg_source = take_pwstr(src_pw);
                    let mut top_pw = PWSTR::null();
                    if wv.Source(&mut top_pw).is_err() {
                        return Ok(());
                    }
                    let top_source = take_pwstr(top_pw);

                    let (Ok(msg_url), Ok(top_url)) =
                        (url::Url::parse(&msg_source), url::Url::parse(&top_source))
                    else {
                        return Ok(());
                    };
                    if !matches!(msg_url.scheme(), "https" | "http")
                        || msg_url.scheme() != top_url.scheme()
                        || msg_url.host_str() != top_url.host_str()
                    {
                        return Ok(());
                    }

                    let mut raw = PWSTR::null();
                    if args.TryGetWebMessageAsString(&mut raw).is_err() {
                        return Ok(());
                    }
                    let msg = take_pwstr(raw);
                    // Jev バッチ判定は最大 16 件のアイコン base64 を含むため最大 4MB まで許可し、
                    // フォロー履歴バッチは最大 32KB、その他通常メッセージは 8KB に制限
                    if msg.len() > 4 * 1024 * 1024 {
                        return Ok(());
                    }
                    let Ok(parsed) = serde_json::from_str::<InboundWebMessage>(&msg) else {
                        return Ok(());
                    };
                    if parsed.token != expected_token {
                        return Ok(());
                    }
                    let max_len = if parsed.msg_type.starts_with("omnisns:jev-") {
                        4 * 1024 * 1024
                    } else if parsed.msg_type.starts_with("omnisns:follow-history-") {
                        32 * 1024
                    } else {
                        8192
                    };
                    if msg.len() > max_len {
                        return Ok(());
                    }

                    // プラットフォーム名は JS 申告値ではなく WebView2 が検証した送信元 URL から決定する。
                    // 既知の 16 プラットフォームに加え、Mastodon/Misskey・その他カタログ/カスタム SNS は
                    // インスタンス設定のホーム URL と同一サイトであれば自サービスのフォロー計測を許可する。
                    let verified_service =
                        detect_platform_service_from_url(&msg_source).map(|s| s.to_string());
                    let is_own_service_site = !home_url_for_msg.is_empty()
                        && is_same_site_url(&msg_source, &home_url_for_msg);

                    match parsed.msg_type.as_str() {
                        "omnisns:follow" => {
                            if verified_service.is_some() || is_own_service_site {
                                cb_follow(verified_service);
                            }
                        }
                        "omnisns:unfollow" => {
                            if verified_service.is_some() || is_own_service_site {
                                cb_unfollow(verified_service);
                            }
                        }
                        "omnisns:account-identity" => {
                            if verified_service.is_some() {
                                if let Some(handle) = parsed
                                    .handle
                                    .as_deref()
                                    .and_then(crate::follow_sync::normalize_account_handle)
                                {
                                    let following =
                                        parsed.following.map(|n| n.min(u32::MAX as u64) as u32);
                                    let followers =
                                        parsed.followers.map(|n| n.min(u32::MAX as u64) as u32);
                                    cb_identity(verified_service, handle, following, followers);
                                }
                            }
                        }
                        "omnisns:open-new-tab" => {
                            if let Some(target_url) = parsed
                                .url
                                .as_deref()
                                .map(|s| s.trim())
                                .filter(|s| {
                                    crate::url_utils::is_http_url(s)
                                        && url::Url::parse(s)
                                            .map(|u| !crate::url_utils::is_internal_tauri_url(&u))
                                            .unwrap_or(false)
                                })
                            {
                                cb_open_new_tab(
                                    target_url.to_string(),
                                    parsed.activate.unwrap_or(false),
                                );
                            }
                        }
                        t if t.starts_with("omnisns:jev-") => {
                            cb_jev(msg);
                        }
                        t if t.starts_with("omnisns:account-filter-") => {
                            cb_af(msg);
                        }
                        t if t.starts_with("omnisns:follow-history-") => {
                            cb_fh(msg_source, msg);
                        }
                        "omnisns:title-sync" => {
                            let synced_title = parsed.title.unwrap_or_default();
                            let unread_override = parsed
                                .unread_override
                                .map(|n| n.min(999) as u32);
                            let cleared = parsed.cleared.unwrap_or(false);
                            let raw_unread = parsed.raw_unread.unwrap_or(0).min(999) as u32;
                            cb_title_sync(synced_title, unread_override, cleared, raw_unread);
                        }
                        _ => {}
                    }
                    Ok(())
                })),
                &mut token,
            );
        }

        if let Ok(wv8) = wv.cast::<ICoreWebView2_8>() {
            let _ = wv8.SetIsMuted(initial_muted);
        }

        // 1. NavigationStarting
        {
            let cb = callbacks.on_navigation_starting.clone();
            let mut token = Default::default();
            let _ = wv.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut uri_pw = PWSTR::null();
                        if args.Uri(&mut uri_pw).is_ok() {
                            let uri = take_pwstr(uri_pw);
                            if uri.eq_ignore_ascii_case("about:blank") {
                                return Ok(());
                            }
                        }
                    }
                    cb();
                    Ok(())
                })),
                &mut token,
            );
        }

        // 2. NavigationCompleted
        {
            let cb = callbacks.on_navigation_completed.clone();
            let mut token = Default::default();
            let _ = wv.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
                    let Some(wv) = sender else {
                        return Ok(());
                    };
                    let (url, can_back, can_fwd) = read_nav_snapshot(&wv);
                    if url.eq_ignore_ascii_case("about:blank") {
                        return Ok(());
                    }

                    let mut is_success = BOOL(1);
                    let mut error_status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                    if let Some(args) = args {
                        let _ = args.IsSuccess(&mut is_success);
                        let _ = args.WebErrorStatus(&mut error_status);
                    }

                    if !is_success.as_bool() {
                        // ERR_ABORTED 相当のリダイレクト・SPA遷移キャンセルは無視する
                        if error_status == COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                            cb(true, None, url, can_back, can_fwd);
                        } else {
                            let label = format_web_error_status(error_status);
                            let detail = format!("{label} ({}) — {url}", error_status.0);
                            cb(false, Some(detail), url, can_back, can_fwd);
                        }
                    } else {
                        cb(true, None, url, can_back, can_fwd);
                    }
                    Ok(())
                })),
                &mut token,
            );
        }

        // 3. HistoryChanged (SPA遷移・戻る/進む状態同期)
        {
            let cb = callbacks.on_nav_flags_changed.clone();
            let mut token = Default::default();
            let _ = wv.add_HistoryChanged(
                &HistoryChangedEventHandler::create(Box::new(move |sender, _| {
                    if let Some(wv) = sender {
                        let (url, can_back, can_fwd) = read_nav_snapshot(&wv);
                        if !url.eq_ignore_ascii_case("about:blank") {
                            cb(url, can_back, can_fwd);
                        }
                    }
                    Ok(())
                })),
                &mut token,
            );
        }

        // 4. SourceChanged
        {
            let cb = callbacks.on_nav_flags_changed.clone();
            let mut token = Default::default();
            let _ = wv.add_SourceChanged(
                &SourceChangedEventHandler::create(Box::new(move |sender, _| {
                    if let Some(wv) = sender {
                        let (url, can_back, can_fwd) = read_nav_snapshot(&wv);
                        if !url.eq_ignore_ascii_case("about:blank") {
                            cb(url, can_back, can_fwd);
                        }
                    }
                    Ok(())
                })),
                &mut token,
            );
        }

        // 5. FaviconChanged (ICoreWebView2_15)
        if let Ok(wv15) = wv.cast::<ICoreWebView2_15>() {
            let cb = callbacks.on_favicon_changed.clone();
            let mut token = Default::default();
            let _ = wv15.add_FaviconChanged(
                &FaviconChangedEventHandler::create(Box::new(move |sender, _| {
                    if let Some(wv) = sender {
                        if let Ok(wv15) = wv.cast::<ICoreWebView2_15>() {
                            let mut uri = PWSTR::null();
                            if wv15.FaviconUri(&mut uri).is_ok() {
                                let favicon = take_pwstr(uri);
                                if is_safe_favicon_url(&favicon) {
                                    cb(favicon);
                                }
                            }
                        }
                    }
                    Ok(())
                })),
                &mut token,
            );
        }

        // 5.5 ZoomFactorChanged (Ctrl+ホイール等のネイティブズームをツールバー＆設定と同期)
        {
            let cb = callbacks.on_zoom_factor_changed.clone();
            let mut token = Default::default();
            let _ = controller.add_ZoomFactorChanged(
                &ZoomFactorChangedEventHandler::create(Box::new(move |sender, _| {
                    if let Some(ctrl) = sender {
                        let mut zoom = 1.0_f64;
                        if ctrl.ZoomFactor(&mut zoom).is_ok() && zoom.is_finite() {
                            cb(zoom);
                        }
                    }
                    Ok(())
                })),
                &mut token,
            );
        }

        // 6. AcceleratorKeyPressed (SNSフォーカス中でも Ctrl+K / Ctrl+1..9 / Ctrl+Alt+1..9 等を捕捉)
        {
            let cb = callbacks.on_shortcut.clone();
            let mut token = Default::default();
            let _ = controller.add_AcceleratorKeyPressed(
                &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let mut kind = Default::default();
                    if args.KeyEventKind(&mut kind).is_err() {
                        return Ok(());
                    }
                    if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                        && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
                    {
                        return Ok(());
                    }

                    let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                    if !ctrl {
                        return Ok(());
                    }
                    let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                    let alt = GetKeyState(VK_MENU.0 as i32) < 0;

                    let mut vkey: u32 = 0;
                    if args.VirtualKey(&mut vkey).is_err() {
                        return Ok(());
                    }

                    // Ctrl + Alt + 1..9 (0x31..=0x39) -> 同一SNS内のアカウント切替
                    if !shift && alt && (0x31..=0x39).contains(&vkey) {
                        let _ = args.SetHandled(true);
                        cb("switch-account", Some((vkey - 0x31) as usize));
                        return Ok(());
                    }

                    // Ctrl + Alt + Left (0x25) / Right (0x27) -> 同一SNS内の前/次アカウント切替
                    if !shift && alt && vkey == 0x25 {
                        let _ = args.SetHandled(true);
                        cb("previous-account", None);
                        return Ok(());
                    }
                    if !shift && alt && vkey == 0x27 {
                        let _ = args.SetHandled(true);
                        cb("next-account", None);
                        return Ok(());
                    }

                    // Ctrl + Shift + T (0x54) -> 閉じたタブを復元
                    if shift && !alt && vkey == 0x54 {
                        let _ = args.SetHandled(true);
                        cb("restore-closed", None);
                        return Ok(());
                    }

                    // Ctrl + T (0x54) -> 新しいタブ
                    if !shift && !alt && vkey == 0x54 {
                        let _ = args.SetHandled(true);
                        cb("new-tab", None);
                        return Ok(());
                    }

                    // Ctrl + W (0x57) -> タブを閉じる
                    if !shift && !alt && vkey == 0x57 {
                        let _ = args.SetHandled(true);
                        cb("close-tab", None);
                        return Ok(());
                    }

                    // Ctrl + Tab / Ctrl + Shift + Tab (0x09) -> 次/前のタブ
                    if !alt && vkey == 0x09 {
                        let _ = args.SetHandled(true);
                        cb(if shift { "previous-tab" } else { "next-tab" }, None);
                        return Ok(());
                    }

                    // Ctrl + '+' / '=' / ';' (VK_OEM_PLUS=0xBB) / Numpad '+' (0x6B) -> 拡大
                    if !alt && (vkey == 0xBB || vkey == 0x6B) {
                        let _ = args.SetHandled(true);
                        cb("zoom-in", None);
                        return Ok(());
                    }

                    // Ctrl + '-' (VK_OEM_MINUS=0xBD) / Numpad '-' (0x6D) -> 縮小
                    if !alt && (vkey == 0xBD || vkey == 0x6D) {
                        let _ = args.SetHandled(true);
                        cb("zoom-out", None);
                        return Ok(());
                    }

                    // Ctrl + '0' (0x30) / Numpad '0' (0x60) -> ズームリセット (100%)
                    if !shift && !alt && (vkey == 0x30 || vkey == 0x60) {
                        let _ = args.SetHandled(true);
                        cb("zoom-reset", None);
                        return Ok(());
                    }

                    // Ctrl + L (0x4C) -> アドレスバーへフォーカス
                    if !shift && !alt && vkey == 0x4C {
                        let _ = args.SetHandled(true);
                        cb("focus-address-bar", None);
                        return Ok(());
                    }

                    // Ctrl + K (0x4B)
                    if !shift && !alt && vkey == 0x4B {
                        let _ = args.SetHandled(true);
                        cb("open-catalog", None);
                        return Ok(());
                    }

                    // Ctrl + 1..9 (0x31..=0x39) -> サイドバーのSNS切替
                    if !shift && !alt && (0x31..=0x39).contains(&vkey) {
                        let _ = args.SetHandled(true);
                        cb("switch-tab", Some((vkey - 0x31) as usize));
                    }

                    Ok(())
                })),
                &mut token,
            );
        }

        // 全ハンドラ・ミュート・ズーム・UA 設定完了後に初期 URL へ遷移させることで
        // 早期 NavigationCompleted / DNS エラー取りこぼしやミュート前の音声再生を防ぐ
        if let Some(target_url) = initial_navigate_url {
            if !target_url.is_empty() {
                let target_h = HSTRING::from(target_url);
                let _ = wv.Navigate(&target_h);
            }
        }
    }
}
