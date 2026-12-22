use super::CapturedFrame;
use crate::monitors::{get_monitor_for_window, get_window_dpi, MonitorDescriptor};
use std::mem::size_of;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, OnceLock,
};
use std::time::{Duration, Instant};
use windows::core::{factory, IInspectable, Interface};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HANDLE, HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Resource, ID3D11Texture2D,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_FORMAT_B8G8R8X8_UNORM,
    DXGI_FORMAT_B8G8R8X8_UNORM_SRGB, DXGI_FORMAT_R10G10B10A2_UNORM,
    DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    DXGI_MODE_ROTATION, DXGI_MODE_ROTATION_ROTATE180, DXGI_MODE_ROTATION_ROTATE270,
    DXGI_MODE_ROTATION_ROTATE90, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIDevice, IDXGIFactory1, IDXGIOutput1,
    IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, CAPTUREBLT, DIB_RGB_COLORS, HMONITOR,
    SRCCOPY,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic, IsWindow, IsWindowVisible};

/// Maximum cumulative time spent retrying `IDXGIOutputDuplication::AcquireNextFrame`
/// on a completely static desktop before releasing the session (~250 ms).
const DXGI_MAX_RETRY_BUDGET_MS: u64 = 250;
const DXGI_POLL_SLICE_MS: u32 = 30;
const WGC_FIRST_FRAME_TIMEOUT_MS: u64 = 500;
const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn PrintWindow(hwnd: isize, hdc_blt: isize, n_flags: u32) -> i32;
}

/// Captures a single frame of `mon`.
/// Uses HDR-capable DXGI Desktop Duplication when Windows Advanced Color (HDR) is enabled on
/// `mon`; otherwise uses lightweight GDI `BitBlt` directly (`0 MB` D3D11/GPU UMD DLLs) and falls
/// back to DXGI only if GDI fails.
pub(crate) fn capture_monitor_one_shot(mon: &MonitorDescriptor) -> Option<CapturedFrame> {
    if crate::monitors::is_monitor_hdr_enabled(mon.handle) {
        if let Some(frame) = capture_monitor_dxgi_isolated(mon) {
            return Some(frame);
        }
        return capture_monitor_gdi(mon);
    }
    if let Some(frame) = capture_monitor_gdi(mon) {
        return Some(frame);
    }
    capture_monitor_dxgi_isolated(mon)
}

/// Captures the entire virtual desktop across all connected monitors into a single CPU RAM
/// `CapturedFrame`. On SDR multi-monitor desktops, reuses a single GDI `CreateDIBSection` scratch
/// buffer across all monitors so neither GPU UMD DLLs nor duplicate per-monitor `Vec<u8>` frames
/// are allocated.
pub(crate) fn capture_virtual_desktop_one_shot() -> Option<CapturedFrame> {
    let monitors = crate::monitors::enumerate_monitors_fast();
    if monitors.is_empty() {
        return None;
    }
    if monitors.len() == 1 {
        return capture_monitor_one_shot(&monitors[0]);
    }

    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    let mut max_mon_w = 0u32;
    let mut max_mon_h = 0u32;
    let mut primary_dpi = 96i32;

    for mon in &monitors {
        min_x = min_x.min(mon.rc_monitor.left);
        min_y = min_y.min(mon.rc_monitor.top);
        max_x = max_x.max(mon.rc_monitor.right);
        max_y = max_y.max(mon.rc_monitor.bottom);
        let mw = (mon.rc_monitor.right - mon.rc_monitor.left).max(0) as u32;
        let mh = (mon.rc_monitor.bottom - mon.rc_monitor.top).max(0) as u32;
        max_mon_w = max_mon_w.max(mw);
        max_mon_h = max_mon_h.max(mh);
        if mon.is_primary {
            primary_dpi = (mon.dpi as i32).max(96);
        }
    }

    let total_w = (max_x - min_x).max(0) as u32;
    let total_h = (max_y - min_y).max(0) as u32;
    if total_w == 0 || total_h == 0 {
        return None;
    }

    let dst_stride = (total_w as usize).checked_mul(4)?;
    let total_bytes = dst_stride.checked_mul(total_h as usize)?;
    // Fill dead zones (between differently sized monitors) with opaque dark graphite.
    let mut bgra = vec![0u8; total_bytes];
    for px in bgra.chunks_exact_mut(4) {
        px[0] = 0x18;
        px[1] = 0x18;
        px[2] = 0x18;
        px[3] = 255;
    }

    let use_hdr_dxgi = crate::monitors::is_any_monitor_hdr_enabled();
    let mut captured_any = false;

    if !use_hdr_dxgi && max_mon_w > 0 && max_mon_h > 0 {
        if capture_monitors_gdi_into(
            &monitors,
            min_x,
            min_y,
            total_w,
            total_h,
            max_mon_w,
            max_mon_h,
            &mut bgra,
        ) {
            captured_any = true;
        }
    }

    if !captured_any {
        for mon in &monitors {
            let Some(mon_frame) = capture_monitor_one_shot(mon) else {
                continue;
            };
            if !mon_frame.is_valid() {
                continue;
            }
            let off_x = (mon.rc_monitor.left - min_x).max(0) as usize;
            let off_y = (mon.rc_monitor.top - min_y).max(0) as usize;
            let copy_w = (mon_frame.width as usize).min((total_w as usize).saturating_sub(off_x));
            let copy_h = (mon_frame.height as usize).min((total_h as usize).saturating_sub(off_y));
            let src_stride = (mon_frame.width as usize) * 4;
            let copy_bytes = copy_w * 4;

            for row in 0..copy_h {
                let src_off = row * src_stride;
                let dst_off = (off_y + row) * dst_stride + off_x * 4;
                bgra[dst_off..dst_off + copy_bytes]
                    .copy_from_slice(&mon_frame.bgra[src_off..src_off + copy_bytes]);
            }
            captured_any = true;
            drop(mon_frame);
        }
    }

    if !captured_any {
        return None;
    }

    Some(CapturedFrame {
        width: total_w,
        height: total_h,
        bgra,
        bounds: RECT {
            left: min_x,
            top: min_y,
            right: max_x,
            bottom: max_y,
        },
        dpi: primary_dpi,
    })
}

fn capture_monitors_gdi_into(
    monitors: &[MonitorDescriptor],
    min_x: i32,
    min_y: i32,
    total_w: u32,
    total_h: u32,
    scratch_w: u32,
    scratch_h: u32,
    dst_bgra: &mut [u8],
) -> bool {
    let dst_stride = (total_w as usize) * 4;
    let scratch_stride = (scratch_w as usize) * 4;

    unsafe {
        let screen_dc = GetDC(HWND::default());
        if screen_dc.0.is_null() {
            return false;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.0.is_null() {
            let _ = ReleaseDC(HWND::default(), screen_dc);
            return false;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: scratch_w as i32,
                biHeight: -(scratch_h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0, // BI_RGB
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(dib_bmp) = CreateDIBSection(
            mem_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            HANDLE::default(),
            0,
        ) else {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(HWND::default(), screen_dc);
            return false;
        };
        if dib_bmp.0.is_null() || bits_ptr.is_null() {
            if !dib_bmp.0.is_null() {
                let _ = DeleteObject(dib_bmp);
            }
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(HWND::default(), screen_dc);
            return false;
        }

        let old = SelectObject(mem_dc, dib_bmp);
        let mut all_ok = true;
        let mut blitted_any = false;

        for mon in monitors {
            let mw = (mon.rc_monitor.right - mon.rc_monitor.left).max(0) as u32;
            let mh = (mon.rc_monitor.bottom - mon.rc_monitor.top).max(0) as u32;
            if mw == 0 || mh == 0 || mw > scratch_w || mh > scratch_h {
                continue;
            }
            let blt_ok = BitBlt(
                mem_dc,
                0,
                0,
                mw as i32,
                mh as i32,
                screen_dc,
                mon.rc_monitor.left,
                mon.rc_monitor.top,
                SRCCOPY | CAPTUREBLT,
            )
            .is_ok();
            if !blt_ok {
                all_ok = false;
                break;
            }
            blitted_any = true;
            let _ = GdiFlush();

            let off_x = (mon.rc_monitor.left - min_x).max(0) as usize;
            let off_y = (mon.rc_monitor.top - min_y).max(0) as usize;
            let copy_w = (mw as usize).min((total_w as usize).saturating_sub(off_x));
            let copy_h = (mh as usize).min((total_h as usize).saturating_sub(off_y));
            let copy_bytes = copy_w * 4;
            let src_base = bits_ptr as *const u8;

            for row in 0..copy_h {
                let src_row =
                    std::slice::from_raw_parts(src_base.add(row * scratch_stride), copy_bytes);
                let dst_off = (off_y + row) * dst_stride + off_x * 4;
                let dst_row = &mut dst_bgra[dst_off..dst_off + copy_bytes];
                dst_row.copy_from_slice(src_row);
                for px in dst_row.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
        }

        SelectObject(mem_dc, old);
        let _ = DeleteObject(dib_bmp);
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(HWND::default(), screen_dc);
        all_ok && blitted_any
    }
}

/// Captures a single frame of `hwnd` via an isolated Windows Graphics Capture session
/// (with the yellow border disabled on supported Windows 11 builds).
/// Falls back to `PrintWindow` on older OS builds or protected/un-capturable windows.
pub(crate) fn capture_window_one_shot(hwnd: HWND) -> Option<CapturedFrame> {
    unsafe {
        if hwnd.0.is_null()
            || !IsWindow(hwnd).as_bool()
            || !IsWindowVisible(hwnd).as_bool()
            || IsIconic(hwnd).as_bool()
        {
            return None;
        }
    }

    if let Some(frame) = capture_window_wgc_isolated(hwnd) {
        return Some(frame);
    }
    capture_window_print_window(hwnd)
}

/// Isolated DXGI Desktop Duplication step: creates D3D11 device + duplication strictly inside
/// this function, copies pixels into CPU RAM, and immediately releases all COM objects on exit.
fn capture_monitor_dxgi_isolated(mon: &MonitorDescriptor) -> Option<CapturedFrame> {
    unsafe {
        let (adapter, output1) = find_dxgi_adapter_and_output(mon.handle)?;

        let feature_levels = [
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];
        let mut device_opt: Option<ID3D11Device> = None;
        let mut context_opt: Option<ID3D11DeviceContext> = None;

        if let Err(err) = D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut device_opt),
            None,
            Some(&mut context_opt),
        ) {
            crate::diag_log::log_warn(
                "screenshots",
                format!("DXGI D3D11CreateDevice failed: {}", err),
            );
            return None;
        }

        let device = device_opt?;
        let context = context_opt?;

        let duplication: IDXGIOutputDuplication = match output1.DuplicateOutput(&device) {
            Ok(d) => d,
            Err(err) => {
                crate::diag_log::log_warn(
                    "screenshots",
                    format!("DXGI DuplicateOutput failed: {}", err),
                );
                return None;
            }
        };
        let dupl_desc = duplication.GetDesc();
        let dupl_rotation = dupl_desc.Rotation;

        let start = Instant::now();
        let budget = Duration::from_millis(DXGI_MAX_RETRY_BUDGET_MS);
        let mut acquired_frame: Option<CapturedFrame> = None;
        let mut attempt: u32 = 0;

        while start.elapsed() < budget {
            attempt += 1;
            let remaining_ms = budget
                .saturating_sub(start.elapsed())
                .as_millis()
                .clamp(1, DXGI_POLL_SLICE_MS as u128) as u32;

            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut desktop_resource: Option<IDXGIResource> = None;

            match duplication.AcquireNextFrame(
                remaining_ms,
                &mut frame_info,
                &mut desktop_resource,
            ) {
                Ok(()) => {
                    let Some(res) = desktop_resource else {
                        let _ = duplication.ReleaseFrame();
                        continue;
                    };

                    // First AcquireNextFrame on a static desktop sometimes returns metadata-empty
                    // frame with LastPresentTime == 0; allow one short retry if time remains,
                    // otherwise copy the desktop texture directly so static screens still succeed.
                    let is_initial_empty =
                        attempt == 1 && frame_info.LastPresentTime == 0 && start.elapsed() < Duration::from_millis(120);
                    if is_initial_empty {
                        drop(res);
                        let _ = duplication.ReleaseFrame();
                        std::thread::sleep(Duration::from_millis(15));
                        continue;
                    }

                    let copied = res
                        .cast::<ID3D11Texture2D>()
                        .ok()
                        .and_then(|tex| {
                            copy_d3d11_texture_to_ram(
                                &device,
                                &context,
                                &tex,
                                mon.rc_monitor,
                                mon.dpi as i32,
                            )
                        })
                        .map(|frame| apply_dxgi_rotation(frame, dupl_rotation));

                    drop(res);
                    let _ = duplication.ReleaseFrame();

                    if copied.is_some() {
                        acquired_frame = copied;
                        break;
                    }
                }
                Err(err) if err.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    continue;
                }
                Err(err) if err.code() == DXGI_ERROR_ACCESS_LOST => {
                    crate::diag_log::log_warn("screenshots", "DXGI_ERROR_ACCESS_LOST during AcquireNextFrame");
                    break;
                }
                Err(err) => {
                    crate::diag_log::log_warn("screenshots", format!("DXGI AcquireNextFrame failed: {}", err));
                    break;
                }
            }
        }

        // Explicitly drop all DXGI / D3D11 COM objects before returning to caller.
        drop(duplication);
        drop(context);
        drop(device);
        drop(output1);
        drop(adapter);

        acquired_frame
    }
}

unsafe fn find_dxgi_adapter_and_output(
    target_hmonitor: HMONITOR,
) -> Option<(IDXGIAdapter, IDXGIOutput1)> {
    let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
    let mut adapter_idx = 0u32;
    while let Ok(adapter) = factory.EnumAdapters(adapter_idx) {
        let mut output_idx = 0u32;
        while let Ok(output) = adapter.EnumOutputs(output_idx) {
            if let Ok(desc) = output.GetDesc() {
                if desc.Monitor == target_hmonitor {
                    if let Ok(output1) = output.cast::<IDXGIOutput1>() {
                        return Some((adapter, output1));
                    }
                }
            }
            output_idx += 1;
        }
        adapter_idx += 1;
    }
    None
}

/// Isolated Windows Graphics Capture session for a single window (`CaptureActiveWindow`).
/// Disables the yellow capture border when supported by the OS and releases all WinRT/D3D11
/// COM objects immediately after copying the frame to RAM.
fn capture_window_wgc_isolated(hwnd: HWND) -> Option<CapturedFrame> {
    unsafe {
        let hr_ro = RoInitialize(RO_INIT_MULTITHREADED);
        let should_ro_uninit = hr_ro.is_ok();

        struct RoGuard(bool);
        impl Drop for RoGuard {
            fn drop(&mut self) {
                if self.0 {
                    unsafe {
                        RoUninitialize();
                    }
                }
            }
        }
        let _ro_guard = RoGuard(should_ro_uninit);

        let feature_levels = [
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];
        let mut device_opt: Option<ID3D11Device> = None;
        let mut context_opt: Option<ID3D11DeviceContext> = None;

        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut device_opt),
            None,
            Some(&mut context_opt),
        )
        .ok()?;

        let device = device_opt?;
        let context = context_opt?;

        let dxgi_device: IDXGIDevice = device.cast().ok()?;
        let inspectable = CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device).ok()?;
        let winrt_device: IDirect3DDevice = inspectable.cast().ok()?;

        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().ok()?;
        let item: GraphicsCaptureItem = match interop.CreateForWindow(hwnd) {
            Ok(it) => it,
            Err(err) => {
                crate::diag_log::log_warn("screenshots", format!("WGC CreateForWindow failed: {}", err));
                return None;
            }
        };

        let size = item.Size().ok()?;
        if size.Width <= 0 || size.Height <= 0 {
            return None;
        }

        let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            1,
            size,
        )
        .ok()?;

        let session: GraphicsCaptureSession = match frame_pool.CreateCaptureSession(&item) {
            Ok(s) => s,
            Err(err) => {
                let _ = frame_pool.Close();
                crate::diag_log::log_warn(
                    "screenshots",
                    format!("WGC CreateCaptureSession failed: {}", err),
                );
                return None;
            }
        };

        // Disable yellow recording border on Windows 11 / supported Windows 10 builds.
        if session.IsBorderRequired().is_ok() {
            let _ = session.SetIsBorderRequired(false);
        }
        let _ = session.SetIsCursorCaptureEnabled(false);

        let (tx, rx) = mpsc::sync_channel::<()>(1);
        let signaled = Arc::new(AtomicBool::new(false));
        let signaled_cb = Arc::clone(&signaled);

        let handler = TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
            move |_sender, _args| {
                if !signaled_cb.swap(true, Ordering::AcqRel) {
                    let _ = tx.try_send(());
                }
                Ok(())
            },
        );
        let token = match frame_pool.FrameArrived(&handler) {
            Ok(t) => t,
            Err(_) => {
                let _ = session.Close();
                let _ = frame_pool.Close();
                return None;
            }
        };

        let dpi = get_window_dpi(hwnd) as i32;
        let mut win_rect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut win_rect);
        let ext_rect = query_extended_frame_bounds(hwnd);

        let mut captured: Option<CapturedFrame> = None;

        match session.StartCapture() {
            Ok(()) => {
                if rx
                    .recv_timeout(Duration::from_millis(WGC_FIRST_FRAME_TIMEOUT_MS))
                    .is_ok()
                {
                    if let Ok(frame) = frame_pool.TryGetNextFrame() {
                        if let Ok(surface) = frame.Surface() {
                            if let Ok(access) = surface.cast::<IDirect3DDxgiInterfaceAccess>() {
                                if let Ok(tex) = access.GetInterface::<ID3D11Texture2D>() {
                                    captured = copy_d3d11_texture_to_ram(
                                        &device,
                                        &context,
                                        &tex,
                                        win_rect,
                                        dpi,
                                    );
                                }
                            }
                        }
                        let _ = frame.Close();
                    }
                } else {
                    crate::diag_log::log_warn("screenshots", "WGC first-frame wait timed out");
                }
            }
            Err(err) => {
                crate::diag_log::log_warn("screenshots", format!("WGC StartCapture failed: {}", err));
            }
        }

        // Immediately stop session, detach callback, and close WinRT/D3D11 resources.
        let _ = frame_pool.RemoveFrameArrived(token);
        let _ = session.Close();
        let _ = frame_pool.Close();
        drop(session);
        drop(frame_pool);
        drop(item);
        drop(interop);
        drop(winrt_device);
        drop(inspectable);
        drop(dxgi_device);
        drop(context);
        drop(device);

        // Trim invisible DWM drop-shadow margins if extended bounds lie cleanly inside the frame.
        captured.map(|frame| crop_window_shadow_margin(frame, win_rect, ext_rect))
    }
}

/// Copies a GPU `ID3D11Texture2D` via a temporary CPU-readable staging texture into a tightly-packed
/// top-down BGRA RAM buffer, forcing opaque alpha = 255.
unsafe fn copy_d3d11_texture_to_ram(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    src_tex: &ID3D11Texture2D,
    bounds: RECT,
    dpi: i32,
) -> Option<CapturedFrame> {
    let mut src_desc = D3D11_TEXTURE2D_DESC::default();
    src_tex.GetDesc(&mut src_desc);
    if src_desc.Width == 0 || src_desc.Height == 0 {
        return None;
    }

    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: src_desc.Width,
        Height: src_desc.Height,
        MipLevels: 1,
        ArraySize: 1,
        Format: if src_desc.Format.0 == 0 {
            DXGI_FORMAT_B8G8R8A8_UNORM
        } else {
            src_desc.Format
        },
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };

    let mut staging_opt: Option<ID3D11Texture2D> = None;
    device
        .CreateTexture2D(&staging_desc, None, Some(&mut staging_opt))
        .ok()?;
    let staging = staging_opt?;

    let src_res: ID3D11Resource = src_tex.cast().ok()?;
    let staging_res: ID3D11Resource = staging.cast().ok()?;
    context.CopyResource(&staging_res, &src_res);

    let width = src_desc.Width;
    let height = src_desc.Height;
    let dst_stride = (width as usize).checked_mul(4)?;
    let total_bytes = dst_stride.checked_mul(height as usize)?;

    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    context
        .Map(&staging_res, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        .ok()?;

    let src_pitch = mapped.RowPitch as usize;
    let fmt = staging_desc.Format;

    let result = if mapped.pData.is_null() {
        None
    } else if fmt == DXGI_FORMAT_B8G8R8A8_UNORM
        || fmt == DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
        || fmt == DXGI_FORMAT_B8G8R8X8_UNORM
        || fmt == DXGI_FORMAT_B8G8R8X8_UNORM_SRGB
    {
        if src_pitch < dst_stride {
            None
        } else {
            let mut bgra = vec![0u8; total_bytes];
            let src_base = mapped.pData as *const u8;
            for row in 0..(height as usize) {
                let src_slice =
                    std::slice::from_raw_parts(src_base.add(row * src_pitch), dst_stride);
                let dst_slice = &mut bgra[row * dst_stride..(row + 1) * dst_stride];
                dst_slice.copy_from_slice(src_slice);
                for px in dst_slice.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
            Some(CapturedFrame {
                width,
                height,
                bgra,
                bounds,
                dpi: dpi.max(96),
            })
        }
    } else if fmt == DXGI_FORMAT_R8G8B8A8_UNORM || fmt == DXGI_FORMAT_R8G8B8A8_UNORM_SRGB {
        if src_pitch < dst_stride {
            None
        } else {
            let mut bgra = vec![0u8; total_bytes];
            let src_base = mapped.pData as *const u8;
            for row in 0..(height as usize) {
                let src_slice =
                    std::slice::from_raw_parts(src_base.add(row * src_pitch), dst_stride);
                let dst_slice = &mut bgra[row * dst_stride..(row + 1) * dst_stride];
                for (s, d) in src_slice.chunks_exact(4).zip(dst_slice.chunks_exact_mut(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 255;
                }
            }
            Some(CapturedFrame {
                width,
                height,
                bgra,
                bounds,
                dpi: dpi.max(96),
            })
        }
    } else if fmt == DXGI_FORMAT_R10G10B10A2_UNORM {
        if src_pitch < dst_stride {
            None
        } else {
            let mut bgra = vec![0u8; total_bytes];
            let src_base = mapped.pData as *const u8;
            for row in 0..(height as usize) {
                let src_slice =
                    std::slice::from_raw_parts(src_base.add(row * src_pitch), dst_stride);
                let dst_slice = &mut bgra[row * dst_stride..(row + 1) * dst_stride];
                for (s, d) in src_slice.chunks_exact(4).zip(dst_slice.chunks_exact_mut(4)) {
                    let packed = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                    let r10 = packed & 0x3FF;
                    let g10 = (packed >> 10) & 0x3FF;
                    let b10 = (packed >> 20) & 0x3FF;
                    d[0] = (b10 >> 2) as u8;
                    d[1] = (g10 >> 2) as u8;
                    d[2] = (r10 >> 2) as u8;
                    d[3] = 255;
                }
            }
            Some(CapturedFrame {
                width,
                height,
                bgra,
                bounds,
                dpi: dpi.max(96),
            })
        }
    } else if fmt == DXGI_FORMAT_R16G16B16A16_FLOAT {
        match (width as usize).checked_mul(8) {
            Some(src_row_bytes) if src_pitch >= src_row_bytes => {
                let lut = f16_scrgb_to_srgb_lut();
                let mut bgra = vec![0u8; total_bytes];
                let src_base = mapped.pData as *const u8;
                for row in 0..(height as usize) {
                    let src_slice =
                        std::slice::from_raw_parts(src_base.add(row * src_pitch), src_row_bytes);
                    let dst_slice = &mut bgra[row * dst_stride..(row + 1) * dst_stride];
                    for (s, d) in src_slice.chunks_exact(8).zip(dst_slice.chunks_exact_mut(4)) {
                        let r_bits = u16::from_le_bytes([s[0], s[1]]);
                        let g_bits = u16::from_le_bytes([s[2], s[3]]);
                        let b_bits = u16::from_le_bytes([s[4], s[5]]);
                        d[0] = f16_scrgb_bits_to_srgb_u8(lut, b_bits);
                        d[1] = f16_scrgb_bits_to_srgb_u8(lut, g_bits);
                        d[2] = f16_scrgb_bits_to_srgb_u8(lut, r_bits);
                        d[3] = 255;
                    }
                }
                Some(CapturedFrame {
                    width,
                    height,
                    bgra,
                    bounds,
                    dpi: dpi.max(96),
                })
            }
            _ => None,
        }
    } else {
        // Unsupported DXGI surface format: return None so caller cleanly falls back to GDI.
        None
    };

    context.Unmap(&staging_res, 0);
    drop(staging_res);
    drop(src_res);
    drop(staging);

    result
}

#[inline]
fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) as u32) << 31;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let frac = (bits & 0x3FF) as u32;

    if exp == 0 {
        if frac == 0 {
            return f32::from_bits(sign);
        }
        // Subnormal half-float
        let mut e = 127 - 14;
        let mut m = frac;
        while (m & 0x400) == 0 {
            m <<= 1;
            e -= 1;
        }
        m &= 0x3FF;
        return f32::from_bits(sign | (e << 23) | (m << 13));
    }
    if exp == 31 {
        return f32::from_bits(sign | 0x7F80_0000 | (frac << 13));
    }
    let f32_exp = exp + (127 - 15);
    f32::from_bits(sign | (f32_exp << 23) | (frac << 13))
}

#[inline]
fn linear_scrgb_to_srgb_u8(v: f32) -> u8 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    // C1-continuous Reinhard shoulder above 0.85 preserves HDR highlights without discontinuity.
    let c = if v <= 0.85 {
        v
    } else {
        let t = v - 0.85;
        0.85 + 0.15 * (t / (t + 0.15))
    }
    .clamp(0.0, 1.0);
    let srgb = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (srgb.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Lazily initialized 32 KB LUT mapping every positive IEEE-754 half-float bit pattern
/// (`0x0000..0x8000`) directly to its tone-mapped sRGB `u8` value.
fn f16_scrgb_to_srgb_lut() -> &'static [u8; 32768] {
    static LUT: OnceLock<Box<[u8; 32768]>> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = vec![0u8; 32768].into_boxed_slice();
        for bits in 0u16..0x8000 {
            table[bits as usize] = linear_scrgb_to_srgb_u8(f16_to_f32(bits));
        }
        table.try_into().expect("f16 sRGB LUT length is 32768")
    })
}

#[inline(always)]
fn f16_scrgb_bits_to_srgb_u8(lut: &[u8; 32768], bits: u16) -> u8 {
    if (bits & 0x8000) != 0 {
        0
    } else {
        lut[bits as usize]
    }
}

/// Rotates an unrotated DXGI Desktop Duplication texture into upright desktop coordinates
/// when the output is rotated 90/180/270 degrees.
fn apply_dxgi_rotation(frame: CapturedFrame, rotation: DXGI_MODE_ROTATION) -> CapturedFrame {
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w == 0 || h == 0 || frame.bgra.len() != w * h * 4 {
        return frame;
    }
    let mon_w = (frame.bounds.right - frame.bounds.left).max(0) as usize;
    let mon_h = (frame.bounds.bottom - frame.bounds.top).max(0) as usize;

    if rotation == DXGI_MODE_ROTATION_ROTATE90 {
        // Only rotate when the acquired texture is in unrotated panel orientation (h x w vs w x h).
        if mon_w == w && mon_h == h && w != h {
            return frame;
        }
        let dst_w = h;
        let dst_h = w;
        let mut out = vec![0u8; dst_w * dst_h * 4];
        for dy in 0..dst_h {
            for dx in 0..dst_w {
                let sx = dy;
                let sy = h - 1 - dx;
                let s_off = (sy * w + sx) * 4;
                let d_off = (dy * dst_w + dx) * 4;
                out[d_off..d_off + 4].copy_from_slice(&frame.bgra[s_off..s_off + 4]);
            }
        }
        CapturedFrame {
            width: dst_w as u32,
            height: dst_h as u32,
            bgra: out,
            bounds: frame.bounds,
            dpi: frame.dpi,
        }
    } else if rotation == DXGI_MODE_ROTATION_ROTATE270 {
        if mon_w == w && mon_h == h && w != h {
            return frame;
        }
        let dst_w = h;
        let dst_h = w;
        let mut out = vec![0u8; dst_w * dst_h * 4];
        for dy in 0..dst_h {
            for dx in 0..dst_w {
                let sx = w - 1 - dy;
                let sy = dx;
                let s_off = (sy * w + sx) * 4;
                let d_off = (dy * dst_w + dx) * 4;
                out[d_off..d_off + 4].copy_from_slice(&frame.bgra[s_off..s_off + 4]);
            }
        }
        CapturedFrame {
            width: dst_w as u32,
            height: dst_h as u32,
            bgra: out,
            bounds: frame.bounds,
            dpi: frame.dpi,
        }
    } else if rotation == DXGI_MODE_ROTATION_ROTATE180 {
        let mut out = vec![0u8; w * h * 4];
        for dy in 0..h {
            for dx in 0..w {
                let sx = w - 1 - dx;
                let sy = h - 1 - dy;
                let s_off = (sy * w + sx) * 4;
                let d_off = (dy * w + dx) * 4;
                out[d_off..d_off + 4].copy_from_slice(&frame.bgra[s_off..s_off + 4]);
            }
        }
        CapturedFrame {
            width: frame.width,
            height: frame.height,
            bgra: out,
            bounds: frame.bounds,
            dpi: frame.dpi,
        }
    } else {
        frame
    }
}

/// Lightweight GDI monitor capture using a single top-down `CreateDIBSection` + `BitBlt`.
fn capture_monitor_gdi(mon: &MonitorDescriptor) -> Option<CapturedFrame> {
    let width = (mon.rc_monitor.right - mon.rc_monitor.left).max(0) as u32;
    let height = (mon.rc_monitor.bottom - mon.rc_monitor.top).max(0) as u32;
    if width == 0 || height == 0 {
        return None;
    }
    let total_bytes = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;

    unsafe {
        let screen_dc = GetDC(HWND::default());
        if screen_dc.0.is_null() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.0.is_null() {
            let _ = ReleaseDC(HWND::default(), screen_dc);
            return None;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0, // BI_RGB
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(dib_bmp) = CreateDIBSection(
            mem_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            HANDLE::default(),
            0,
        ) else {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(HWND::default(), screen_dc);
            return None;
        };
        if dib_bmp.0.is_null() || bits_ptr.is_null() {
            if !dib_bmp.0.is_null() {
                let _ = DeleteObject(dib_bmp);
            }
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(HWND::default(), screen_dc);
            return None;
        }

        let old = SelectObject(mem_dc, dib_bmp);
        let blt_ok = BitBlt(
            mem_dc,
            0,
            0,
            width as i32,
            height as i32,
            screen_dc,
            mon.rc_monitor.left,
            mon.rc_monitor.top,
            SRCCOPY | CAPTUREBLT,
        )
        .is_ok();

        let frame = if blt_ok {
            let _ = GdiFlush();
            let src = std::slice::from_raw_parts(bits_ptr as *const u8, total_bytes);
            let mut bgra = src.to_vec();
            for px in bgra.chunks_exact_mut(4) {
                px[3] = 255;
            }
            Some(CapturedFrame {
                width,
                height,
                bgra,
                bounds: mon.rc_monitor,
                dpi: (mon.dpi as i32).max(96),
            })
        } else {
            None
        };

        SelectObject(mem_dc, old);
        let _ = DeleteObject(dib_bmp);
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(HWND::default(), screen_dc);

        frame
    }
}

/// Fallback window capture via `PrintWindow(PW_RENDERFULLCONTENT)` for older Windows builds
/// or windows where WGC is unavailable.
fn capture_window_print_window(hwnd: HWND) -> Option<CapturedFrame> {
    unsafe {
        let mut win_rect = RECT::default();
        GetWindowRect(hwnd, &mut win_rect).ok()?;
        let ext_rect = query_extended_frame_bounds(hwnd);

        let width = (win_rect.right - win_rect.left).max(0) as u32;
        let height = (win_rect.bottom - win_rect.top).max(0) as u32;
        if width == 0 || height == 0 {
            return None;
        }

        let screen_dc = GetDC(HWND::default());
        if screen_dc.0.is_null() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.0.is_null() {
            let _ = ReleaseDC(HWND::default(), screen_dc);
            return None;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(
            mem_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            HANDLE::default(),
            0,
        );
        let Ok(dib_bmp) = dib else {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(HWND::default(), screen_dc);
            return None;
        };
        if dib_bmp.0.is_null() || bits_ptr.is_null() {
            if !dib_bmp.0.is_null() {
                let _ = DeleteObject(dib_bmp);
            }
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(HWND::default(), screen_dc);
            return None;
        }

        let old = SelectObject(mem_dc, dib_bmp);
        let mut ok = PrintWindow(hwnd.0 as isize, mem_dc.0 as isize, PW_RENDERFULLCONTENT) != 0;
        if !ok {
            ok = PrintWindow(hwnd.0 as isize, mem_dc.0 as isize, 0) != 0;
        }

        let frame = if ok {
            let _ = GdiFlush();
            let total = (width as usize) * (height as usize) * 4;
            let src = std::slice::from_raw_parts(bits_ptr as *const u8, total);
            let mut bgra = src.to_vec();
            for px in bgra.chunks_exact_mut(4) {
                px[3] = 255;
            }
            let dpi = get_monitor_for_window(hwnd)
                .map(|m| m.dpi as i32)
                .unwrap_or_else(|| get_window_dpi(hwnd) as i32);
            Some(CapturedFrame {
                width,
                height,
                bgra,
                bounds: win_rect,
                dpi: dpi.max(96),
            })
        } else {
            None
        };

        SelectObject(mem_dc, old);
        let _ = DeleteObject(dib_bmp);
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(HWND::default(), screen_dc);

        frame.map(|f| crop_window_shadow_margin(f, win_rect, ext_rect))
    }
}

unsafe fn query_extended_frame_bounds(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        &mut rect as *mut RECT as *mut _,
        size_of::<RECT>() as u32,
    )
    .is_ok()
        && rect.right > rect.left
        && rect.bottom > rect.top
    {
        Some(rect)
    } else {
        None
    }
}

/// Trims invisible Windows 10/11 DWM resize shadow borders when `GetWindowRect` matches the
/// captured frame dimensions and `DWMWA_EXTENDED_FRAME_BOUNDS` sits strictly inside.
fn crop_window_shadow_margin(
    frame: CapturedFrame,
    win_rect: RECT,
    ext_rect: Option<RECT>,
) -> CapturedFrame {
    let Some(ext) = ext_rect else {
        return frame;
    };
    let win_w = (win_rect.right - win_rect.left).max(0) as u32;
    let win_h = (win_rect.bottom - win_rect.top).max(0) as u32;
    if win_w != frame.width || win_h != frame.height {
        return frame;
    }

    let dx = (ext.left - win_rect.left).max(0) as u32;
    let dy = (ext.top - win_rect.top).max(0) as u32;
    let cw = (ext.right - ext.left).max(0) as u32;
    let ch = (ext.bottom - ext.top).max(0) as u32;

    if (dx > 0 || dy > 0 || cw < frame.width || ch < frame.height)
        && cw > 0
        && ch > 0
        && dx.saturating_add(cw) <= frame.width
        && dy.saturating_add(ch) <= frame.height
    {
        frame.crop(dx, dy, cw, ch).unwrap_or(frame)
    } else {
        frame
    }
}
