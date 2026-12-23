//! Static Tailscale ABI binding for the iOS PacketTunnel host.

use std::ffi::c_char;

use super::{ABI_VERSION, Bound, Callbacks, Library, LoadError, rx_ring};

unsafe extern "C" {
    fn cts_runtime_bytes() -> i64;
    fn cts_abi_version() -> i32;
    fn cts_rx_ring_layout(out: *mut rx_ring::RawRxLayout);
    fn cts_start(
        config: *const c_char,
        length: usize,
        callbacks: *const Callbacks,
        why: *mut c_char,
        why_len: *mut usize,
    ) -> i64;
    fn cts_rx_ring_acquire(handle: i64) -> *mut rx_ring::RawRxRing;
    fn cts_rx_ring_release(ring: *mut rx_ring::RawRxRing);
    fn cts_rx_space(handle: i64);
    fn cts_send(
        handle: i64,
        packets: *const *const u8,
        lens: *const usize,
        gso_sizes: *const u16,
        count: usize,
    ) -> usize;
    fn cts_query_dns(handle: i64, id: u64, query: *const u8, length: usize) -> i32;
    fn cts_control(handle: i64, id: u64, request: *const c_char, length: usize) -> i32;
    fn cts_serve_peerapi(
        handle: i64,
        conn: i64,
        remote: *const c_char,
        remote_len: usize,
        local: *const c_char,
        local_len: usize,
    ) -> i32;
    fn cts_link_changed(handle: i64);
    fn cts_stop(handle: i64);
    fn cts_conn_ready(conn: i64, dir: i32);
    fn cts_set_default_interface(name: *const c_char, length: usize);
}

pub(super) fn load() -> Result<Bound, LoadError> {
    // SAFETY: the Go archive is linked into this binary and exports the checked C ABI.
    let found = unsafe { cts_abi_version() };
    if found != ABI_VERSION {
        return Err(LoadError::Version { found });
    }
    let mut found_layout = rx_ring::RawRxLayout::default();
    let layout_fn: rx_ring::RxLayoutFn = cts_rx_ring_layout;
    // SAFETY: the Go side writes one RawRxLayout into this valid buffer.
    unsafe { layout_fn(&raw mut found_layout) };
    let expected_layout = rx_ring::RawRxLayout::expected();
    if found_layout != expected_layout {
        return Err(LoadError::Layout {
            detail: format!("found {found_layout:?}, expected {expected_layout:?}"),
        });
    }
    Ok(Bound {
        runtime_bytes: Some(cts_runtime_bytes),
        start: cts_start,
        rx_ring_acquire: cts_rx_ring_acquire,
        rx_ring_release: cts_rx_ring_release,
        rx_space: cts_rx_space,
        send: cts_send,
        query_dns: cts_query_dns,
        control: cts_control,
        serve_peerapi: cts_serve_peerapi,
        link_changed: cts_link_changed,
        stop: cts_stop,
        conn_ready: cts_conn_ready,
    })
}

pub fn set_default_interface(name: &str) {
    if Library::get().is_err() {
        return;
    }
    // SAFETY: name lives for the call and Go copies its bytes.
    unsafe { cts_set_default_interface(name.as_ptr().cast(), name.len()) }
}
