use crate::screenshots::io::{PixelBuffer, PixelSurface};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::OnceLock;
use windows::core::{w, PCSTR};
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, SelectObject,
    SetBkMode, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

const D2D1_FACTORY_TYPE_SINGLE_THREADED: u32 = 0;
const D2D1_RENDER_TARGET_TYPE_HARDWARE: u32 = 2;
const D2D1_RENDER_TARGET_USAGE_NONE: u32 = 0;
const D2D1_FEATURE_LEVEL_DEFAULT: u32 = 0;
const D2D1_PRESENT_OPTIONS_NONE: u32 = 0;

const DXGI_FORMAT_UNKNOWN: u32 = 0;
const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;

const D2D1_ALPHA_MODE_UNKNOWN: u32 = 0;
const D2D1_ALPHA_MODE_PREMULTIPLIED: u32 = 1;
const D2D1_ALPHA_MODE_IGNORE: u32 = 3;

const D2D1_EXTEND_MODE_WRAP: u32 = 1;
pub(crate) const D2D1_INTERP_NEAREST: u32 = 0;
pub(crate) const D2D1_INTERP_LINEAR: u32 = 1;

pub(crate) const D2D1_AA_PER_PRIMITIVE: u32 = 0;
pub(crate) const D2D1_AA_ALIASED: u32 = 1;

const D2D1_WINDOW_STATE_OCCLUDED: u32 = 1;
pub(crate) const D2DERR_RECREATE_TARGET: i32 = 0x8899_000C_u32 as i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct RawGuid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

/// `{06152247-6f50-465a-9245-118bfd3b6007}`
const IID_ID2D1_FACTORY: RawGuid = RawGuid {
    data1: 0x0615_2247,
    data2: 0x6F50,
    data3: 0x465A,
    data4: [0x92, 0x45, 0x11, 0x8B, 0xFD, 0x3B, 0x60, 0x07],
};

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct D2dSizeU {
    pub(super) width: u32,
    pub(super) height: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct D2dRectU {
    pub(crate) left: u32,
    pub(crate) top: u32,
    pub(crate) right: u32,
    pub(crate) bottom: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct D2dPoint2F {
    pub(crate) x: f32,
    pub(crate) y: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct D2dRectF {
    pub(crate) left: f32,
    pub(crate) top: f32,
    pub(crate) right: f32,
    pub(crate) bottom: f32,
}

impl D2dRectF {
    #[inline]
    pub(crate) fn from_rect(r: RECT) -> Self {
        Self {
            left: r.left as f32,
            top: r.top as f32,
            right: r.right as f32,
            bottom: r.bottom as f32,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct D2dRoundedRect {
    pub(crate) rect: D2dRectF,
    pub(crate) radius_x: f32,
    pub(crate) radius_y: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct D2dEllipse {
    pub(crate) point: D2dPoint2F,
    pub(crate) radius_x: f32,
    pub(crate) radius_y: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct D2dColorF {
    pub(crate) r: f32,
    pub(crate) g: f32,
    pub(crate) b: f32,
    pub(crate) a: f32,
}

#[inline]
pub(crate) fn colorref_to_d2d(c: COLORREF, alpha: f32) -> D2dColorF {
    let v = c.0;
    D2dColorF {
        r: (v & 0xFF) as f32 / 255.0,
        g: ((v >> 8) & 0xFF) as f32 / 255.0,
        b: ((v >> 16) & 0xFF) as f32 / 255.0,
        a: alpha,
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D2dPixelFormat {
    format: u32,
    alpha_mode: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D2dRenderTargetProperties {
    rt_type: u32,
    pixel_format: D2dPixelFormat,
    dpi_x: f32,
    dpi_y: f32,
    usage: u32,
    min_level: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D2dHwndRenderTargetProperties {
    hwnd: HWND,
    pixel_size: D2dSizeU,
    present_options: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D2dBitmapProperties {
    pixel_format: D2dPixelFormat,
    dpi_x: f32,
    dpi_y: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D2dBitmapBrushProperties {
    extend_mode_x: u32,
    extend_mode_y: u32,
    interpolation_mode: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct D2dMatrix3x2F {
    pub(crate) m: [[f32; 2]; 3],
}

impl D2dMatrix3x2F {
    #[inline]
    pub(crate) const fn identity() -> Self {
        Self {
            m: [[1.0, 0.0], [0.0, 1.0], [0.0, 0.0]],
        }
    }

    #[inline]
    pub(crate) const fn translation(x: f32, y: f32) -> Self {
        Self {
            m: [[1.0, 0.0], [0.0, 1.0], [x, y]],
        }
    }

    #[inline]
    pub(crate) fn rotate_translate(cos_a: f32, sin_a: f32, tx: f32, ty: f32) -> Self {
        Self {
            m: [[cos_a, sin_a], [-sin_a, cos_a], [tx, ty]],
        }
    }

    /// Exact clockwise quarter-turn rotation matrix (`0..4`) around `(cx, cy)`.
    #[inline]
    fn rotate_quarters_around(quarters: u8, cx: f32, cy: f32) -> Self {
        match quarters & 3 {
            1 => Self {
                m: [[0.0, 1.0], [-1.0, 0.0], [cx + cy, cy - cx]],
            },
            2 => Self {
                m: [[-1.0, 0.0], [0.0, -1.0], [2.0 * cx, 2.0 * cy]],
            },
            3 => Self {
                m: [[0.0, -1.0], [1.0, 0.0], [cx - cy, cx + cy]],
            },
            _ => Self::identity(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct D2dBrushProperties {
    opacity: f32,
    transform: D2dMatrix3x2F,
}

type D2d1CreateFactoryFn = unsafe extern "system" fn(
    factory_type: u32,
    riid: *const RawGuid,
    factory_options: *const c_void,
    factory: *mut *mut c_void,
) -> i32;

fn d2d1_create_factory_proc() -> Option<D2d1CreateFactoryFn> {
    static PROC: OnceLock<Option<D2d1CreateFactoryFn>> = OnceLock::new();
    *PROC.get_or_init(|| unsafe {
        let Ok(hmod) = LoadLibraryExW(
            w!("d2d1.dll"),
            HANDLE::default(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        ) else {
            return None;
        };
        let proc = GetProcAddress(hmod, PCSTR(b"D2D1CreateFactory\0".as_ptr()))?;
        Some(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            D2d1CreateFactoryFn,
        >(proc))
    })
}

#[inline]
unsafe fn vtable_entry(obj: *mut c_void, index: usize) -> *const c_void {
    let vtbl = *(obj as *const *const *const c_void);
    *vtbl.add(index)
}

/// Minimal RAII wrapper for a Direct2D COM object (`IUnknown::Release` on drop).
struct ComObj(*mut c_void);

impl ComObj {
    #[inline]
    unsafe fn from_raw(ptr: *mut c_void) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for ComObj {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(vtable_entry(self.0, 2));
                release(self.0);
            }
            self.0 = ptr::null_mut();
        }
    }
}

pub(crate) struct D2dFactory(ComObj);

impl D2dFactory {
    pub(crate) unsafe fn create() -> Option<Self> {
        let create_fn = d2d1_create_factory_proc()?;
        let mut raw: *mut c_void = ptr::null_mut();
        let hr = create_fn(
            D2D1_FACTORY_TYPE_SINGLE_THREADED,
            &IID_ID2D1_FACTORY,
            ptr::null(),
            &mut raw,
        );
        if hr < 0 {
            return None;
        }
        ComObj::from_raw(raw).map(Self)
    }

    pub(crate) unsafe fn create_hwnd_render_target(
        &self,
        hwnd: HWND,
        w: u32,
        h: u32,
    ) -> Option<D2dHwndTarget> {
        let rt_props = D2dRenderTargetProperties {
            rt_type: D2D1_RENDER_TARGET_TYPE_HARDWARE,
            pixel_format: D2dPixelFormat {
                format: DXGI_FORMAT_UNKNOWN,
                alpha_mode: D2D1_ALPHA_MODE_UNKNOWN,
            },
            dpi_x: 0.0,
            dpi_y: 0.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            min_level: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let hwnd_props = D2dHwndRenderTargetProperties {
            hwnd,
            pixel_size: D2dSizeU {
                width: w.max(1),
                height: h.max(1),
            },
            present_options: D2D1_PRESENT_OPTIONS_NONE,
        };
        let mut raw: *mut c_void = ptr::null_mut();
        // ID2D1Factory::CreateHwndRenderTarget = slot 14
        let f: unsafe extern "system" fn(
            *mut c_void,
            *const D2dRenderTargetProperties,
            *const D2dHwndRenderTargetProperties,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(vtable_entry(self.0.as_ptr(), 14));
        let hr = f(self.0.as_ptr(), &rt_props, &hwnd_props, &mut raw);
        if hr < 0 {
            return None;
        }
        let target = D2dHwndTarget(ComObj::from_raw(raw)?);
        // Pin DIP coordinate space to 96 DPI so 1 DIP == 1 physical client pixel
        // (matching Easilith's Per-Monitor DPI v2 physical-pixel layout).
        target.set_dpi(96.0, 96.0);
        Some(target)
    }
}

pub(crate) struct D2dBitmap {
    obj: ComObj,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) has_alpha: bool,
}

impl D2dBitmap {
    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.obj.as_ptr()
    }

    pub(crate) unsafe fn copy_from_memory(&self, src: *const c_void, pitch: u32) -> i32 {
        // ID2D1Bitmap::CopyFromMemory = slot 10
        let f: unsafe extern "system" fn(
            *mut c_void,
            *const D2dRectU,
            *const c_void,
            u32,
        ) -> i32 = std::mem::transmute(vtable_entry(self.obj.as_ptr(), 10));
        f(self.obj.as_ptr(), ptr::null(), src, pitch)
    }

    pub(crate) unsafe fn copy_subrect_from_memory(
        &self,
        dst_rect: &D2dRectU,
        src: *const c_void,
        pitch: u32,
    ) -> i32 {
        // ID2D1Bitmap::CopyFromMemory = slot 10
        let f: unsafe extern "system" fn(
            *mut c_void,
            *const D2dRectU,
            *const c_void,
            u32,
        ) -> i32 = std::mem::transmute(vtable_entry(self.obj.as_ptr(), 10));
        f(self.obj.as_ptr(), dst_rect, src, pitch)
    }
}

pub(crate) struct D2dSolidBrush(ComObj);

impl D2dSolidBrush {
    #[inline]
    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    #[inline]
    pub(crate) unsafe fn set_color(&self, color: D2dColorF) {
        // ID2D1SolidColorBrush::SetColor = slot 8
        let f: unsafe extern "system" fn(*mut c_void, *const D2dColorF) =
            std::mem::transmute(vtable_entry(self.0.as_ptr(), 8));
        f(self.0.as_ptr(), &color);
    }
}

pub(crate) struct D2dBitmapBrush(ComObj);

impl D2dBitmapBrush {
    #[inline]
    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    #[inline]
    pub(crate) unsafe fn set_transform(&self, m: &D2dMatrix3x2F) {
        // ID2D1Brush::SetTransform = slot 5
        let f: unsafe extern "system" fn(*mut c_void, *const D2dMatrix3x2F) =
            std::mem::transmute(vtable_entry(self.0.as_ptr(), 5));
        f(self.0.as_ptr(), m);
    }
}

pub(crate) struct D2dHwndTarget(ComObj);

impl D2dHwndTarget {
    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub(crate) unsafe fn create_bitmap(
        &self,
        w: u32,
        h: u32,
        src: *const c_void,
        pitch: u32,
        premultiplied_alpha: bool,
    ) -> Result<D2dBitmap, i32> {
        let props = D2dBitmapProperties {
            pixel_format: D2dPixelFormat {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alpha_mode: if premultiplied_alpha {
                    D2D1_ALPHA_MODE_PREMULTIPLIED
                } else {
                    D2D1_ALPHA_MODE_IGNORE
                },
            },
            dpi_x: 96.0,
            dpi_y: 96.0,
        };
        let mut raw: *mut c_void = ptr::null_mut();
        // ID2D1RenderTarget::CreateBitmap = slot 4
        let f: unsafe extern "system" fn(
            *mut c_void,
            D2dSizeU,
            *const c_void,
            u32,
            *const D2dBitmapProperties,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(vtable_entry(self.as_ptr(), 4));
        let hr = f(
            self.as_ptr(),
            D2dSizeU {
                width: w,
                height: h,
            },
            src,
            pitch,
            &props,
            &mut raw,
        );
        if hr < 0 {
            return Err(hr);
        }
        let Some(obj) = ComObj::from_raw(raw) else {
            return Err(-1);
        };
        Ok(D2dBitmap {
            obj,
            width: w,
            height: h,
            has_alpha: premultiplied_alpha,
        })
    }

    pub(crate) unsafe fn create_bitmap_brush_wrap_nearest(&self, bmp: &D2dBitmap) -> Option<D2dBitmapBrush> {
        let b_props = D2dBitmapBrushProperties {
            extend_mode_x: D2D1_EXTEND_MODE_WRAP,
            extend_mode_y: D2D1_EXTEND_MODE_WRAP,
            interpolation_mode: D2D1_INTERP_NEAREST,
        };
        let props = D2dBrushProperties {
            opacity: 1.0,
            transform: D2dMatrix3x2F::identity(),
        };
        let mut raw: *mut c_void = ptr::null_mut();
        // ID2D1RenderTarget::CreateBitmapBrush = slot 7
        let f: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const D2dBitmapBrushProperties,
            *const D2dBrushProperties,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(vtable_entry(self.as_ptr(), 7));
        let hr = f(self.as_ptr(), bmp.as_ptr(), &b_props, &props, &mut raw);
        if hr < 0 {
            return None;
        }
        ComObj::from_raw(raw).map(D2dBitmapBrush)
    }

    pub(crate) unsafe fn create_solid_brush(&self, color: D2dColorF) -> Option<D2dSolidBrush> {
        let mut raw: *mut c_void = ptr::null_mut();
        // ID2D1RenderTarget::CreateSolidColorBrush = slot 8
        let f: unsafe extern "system" fn(
            *mut c_void,
            *const D2dColorF,
            *const D2dBrushProperties,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute(vtable_entry(self.as_ptr(), 8));
        let hr = f(self.as_ptr(), &color, ptr::null(), &mut raw);
        if hr < 0 {
            return None;
        }
        ComObj::from_raw(raw).map(D2dSolidBrush)
    }

    #[inline]
    pub(crate) unsafe fn draw_line(
        &self,
        p0: D2dPoint2F,
        p1: D2dPoint2F,
        brush: *mut c_void,
        stroke_w: f32,
    ) {
        // ID2D1RenderTarget::DrawLine = slot 15
        let f: unsafe extern "system" fn(
            *mut c_void,
            D2dPoint2F,
            D2dPoint2F,
            *mut c_void,
            f32,
            *mut c_void,
        ) = std::mem::transmute(vtable_entry(self.as_ptr(), 15));
        f(self.as_ptr(), p0, p1, brush, stroke_w, ptr::null_mut());
    }

    #[inline]
    pub(crate) unsafe fn draw_rectangle(&self, rect: &D2dRectF, brush: *mut c_void, stroke_w: f32) {
        // ID2D1RenderTarget::DrawRectangle = slot 16
        let f: unsafe extern "system" fn(
            *mut c_void,
            *const D2dRectF,
            *mut c_void,
            f32,
            *mut c_void,
        ) = std::mem::transmute(vtable_entry(self.as_ptr(), 16));
        f(self.as_ptr(), rect, brush, stroke_w, ptr::null_mut());
    }

    #[inline]
    pub(crate) unsafe fn fill_rectangle(&self, rect: &D2dRectF, brush: *mut c_void) {
        // ID2D1RenderTarget::FillRectangle = slot 17
        let f: unsafe extern "system" fn(*mut c_void, *const D2dRectF, *mut c_void) =
            std::mem::transmute(vtable_entry(self.as_ptr(), 17));
        f(self.as_ptr(), rect, brush);
    }

    #[inline]
    pub(crate) unsafe fn draw_rounded_rectangle(
        &self,
        rrect: &D2dRoundedRect,
        brush: *mut c_void,
        stroke_w: f32,
    ) {
        // ID2D1RenderTarget::DrawRoundedRectangle = slot 18
        let f: unsafe extern "system" fn(
            *mut c_void,
            *const D2dRoundedRect,
            *mut c_void,
            f32,
            *mut c_void,
        ) = std::mem::transmute(vtable_entry(self.as_ptr(), 18));
        f(self.as_ptr(), rrect, brush, stroke_w, ptr::null_mut());
    }

    #[inline]
    pub(crate) unsafe fn fill_rounded_rectangle(&self, rrect: &D2dRoundedRect, brush: *mut c_void) {
        // ID2D1RenderTarget::FillRoundedRectangle = slot 19
        let f: unsafe extern "system" fn(*mut c_void, *const D2dRoundedRect, *mut c_void) =
            std::mem::transmute(vtable_entry(self.as_ptr(), 19));
        f(self.as_ptr(), rrect, brush);
    }

    #[inline]
    pub(crate) unsafe fn draw_ellipse(&self, ellipse: &D2dEllipse, brush: *mut c_void, stroke_w: f32) {
        // ID2D1RenderTarget::DrawEllipse = slot 20
        let f: unsafe extern "system" fn(
            *mut c_void,
            *const D2dEllipse,
            *mut c_void,
            f32,
            *mut c_void,
        ) = std::mem::transmute(vtable_entry(self.as_ptr(), 20));
        f(self.as_ptr(), ellipse, brush, stroke_w, ptr::null_mut());
    }

    #[inline]
    pub(crate) unsafe fn fill_ellipse(&self, ellipse: &D2dEllipse, brush: *mut c_void) {
        // ID2D1RenderTarget::FillEllipse = slot 21
        let f: unsafe extern "system" fn(*mut c_void, *const D2dEllipse, *mut c_void) =
            std::mem::transmute(vtable_entry(self.as_ptr(), 21));
        f(self.as_ptr(), ellipse, brush);
    }

    #[inline]
    pub(crate) unsafe fn draw_bitmap(
        &self,
        bmp: &D2dBitmap,
        dst_rect: &D2dRectF,
        opacity: f32,
        interp_mode: u32,
    ) {
        // ID2D1RenderTarget::DrawBitmap = slot 26
        let f: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const D2dRectF,
            f32,
            u32,
            *const D2dRectF,
        ) = std::mem::transmute(vtable_entry(self.as_ptr(), 26));
        f(
            self.as_ptr(),
            bmp.as_ptr(),
            dst_rect,
            opacity,
            interp_mode,
            ptr::null(),
        );
    }

    #[inline]
    pub(crate) unsafe fn draw_bitmap_subrect(
        &self,
        bmp: &D2dBitmap,
        dst_rect: &D2dRectF,
        src_rect: &D2dRectF,
        opacity: f32,
        interp_mode: u32,
    ) {
        // ID2D1RenderTarget::DrawBitmap = slot 26
        let f: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const D2dRectF,
            f32,
            u32,
            *const D2dRectF,
        ) = std::mem::transmute(vtable_entry(self.as_ptr(), 26));
        f(
            self.as_ptr(),
            bmp.as_ptr(),
            dst_rect,
            opacity,
            interp_mode,
            src_rect,
        );
    }

    #[inline]
    pub(crate) unsafe fn set_transform(&self, m: &D2dMatrix3x2F) {
        // ID2D1RenderTarget::SetTransform = slot 30
        let f: unsafe extern "system" fn(*mut c_void, *const D2dMatrix3x2F) =
            std::mem::transmute(vtable_entry(self.as_ptr(), 30));
        f(self.as_ptr(), m);
    }

    #[inline]
    pub(crate) unsafe fn set_antialias_mode(&self, mode: u32) {
        // ID2D1RenderTarget::SetAntialiasMode = slot 32
        let f: unsafe extern "system" fn(*mut c_void, u32) =
            std::mem::transmute(vtable_entry(self.as_ptr(), 32));
        f(self.as_ptr(), mode);
    }

    #[inline]
    pub(crate) unsafe fn push_axis_aligned_clip(&self, rect: &D2dRectF, aa_mode: u32) {
        // ID2D1RenderTarget::PushAxisAlignedClip = slot 45
        let f: unsafe extern "system" fn(*mut c_void, *const D2dRectF, u32) =
            std::mem::transmute(vtable_entry(self.as_ptr(), 45));
        f(self.as_ptr(), rect, aa_mode);
    }

    #[inline]
    pub(crate) unsafe fn pop_axis_aligned_clip(&self) {
        // ID2D1RenderTarget::PopAxisAlignedClip = slot 46
        let f: unsafe extern "system" fn(*mut c_void) =
            std::mem::transmute(vtable_entry(self.as_ptr(), 46));
        f(self.as_ptr());
    }

    #[inline]
    pub(crate) unsafe fn clear(&self, color: D2dColorF) {
        // ID2D1RenderTarget::Clear = slot 47
        let f: unsafe extern "system" fn(*mut c_void, *const D2dColorF) =
            std::mem::transmute(vtable_entry(self.as_ptr(), 47));
        f(self.as_ptr(), &color);
    }

    #[inline]
    pub(crate) unsafe fn begin_draw(&self) {
        // ID2D1RenderTarget::BeginDraw = slot 48
        let f: unsafe extern "system" fn(*mut c_void) =
            std::mem::transmute(vtable_entry(self.as_ptr(), 48));
        f(self.as_ptr());
    }

    #[inline]
    pub(crate) unsafe fn end_draw(&self) -> i32 {
        // ID2D1RenderTarget::EndDraw = slot 49
        let f: unsafe extern "system" fn(*mut c_void, *mut u64, *mut u64) -> i32 =
            std::mem::transmute(vtable_entry(self.as_ptr(), 49));
        f(self.as_ptr(), ptr::null_mut(), ptr::null_mut())
    }

    #[inline]
    unsafe fn set_dpi(&self, dpi_x: f32, dpi_y: f32) {
        // ID2D1RenderTarget::SetDpi = slot 51
        let f: unsafe extern "system" fn(*mut c_void, f32, f32) =
            std::mem::transmute(vtable_entry(self.as_ptr(), 51));
        f(self.as_ptr(), dpi_x, dpi_y);
    }

    #[inline]
    pub(crate) unsafe fn get_maximum_bitmap_size(&self) -> u32 {
        // ID2D1RenderTarget::GetMaximumBitmapSize = slot 55
        let f: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(vtable_entry(self.as_ptr(), 55));
        f(self.as_ptr())
    }

    #[inline]
    pub(crate) unsafe fn check_window_state(&self) -> u32 {
        // ID2D1HwndRenderTarget::CheckWindowState = slot 57
        let f: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(vtable_entry(self.as_ptr(), 57));
        f(self.as_ptr())
    }

    #[inline]
    pub(crate) unsafe fn is_occluded(&self) -> bool {
        (self.check_window_state() & D2D1_WINDOW_STATE_OCCLUDED) != 0
    }

    #[inline]
    pub(crate) unsafe fn resize(&self, w: u32, h: u32) -> i32 {
        // ID2D1HwndRenderTarget::Resize = slot 58
        let sz = D2dSizeU {
            width: w.max(1),
            height: h.max(1),
        };
        let f: unsafe extern "system" fn(*mut c_void, *const D2dSizeU) -> i32 =
            std::mem::transmute(vtable_entry(self.as_ptr(), 58));
        f(self.as_ptr(), &sz)
    }
}

const TILE_SIZE_MAX: u32 = 2048;
/// Soft VRAM budget bounds shared across all viewer surface slots.
const MIN_VRAM_TILE_BYTES: usize = 256 * 1024 * 1024;
const DEFAULT_VRAM_TILE_BYTES: usize = 512 * 1024 * 1024;
const MAX_VRAM_TILE_BYTES: usize = 1024 * 1024 * 1024;
/// Retain up to 1 full `2048×2048` tile (`16 MiB`) during active panning; `trim_transient_buffers`
/// frees it completely on idle.
const MAX_ACTIVE_SCRATCH_BYTES: usize =
    (TILE_SIZE_MAX as usize) * (TILE_SIZE_MAX as usize) * 4;
const VIEWER_SLOT_COUNT: usize = 7;

/// `{770aae78-f26f-4dba-a829-253c83d1b387}`
const IID_IDXGI_FACTORY1: RawGuid = RawGuid {
    data1: 0x770A_AE78,
    data2: 0xF26F,
    data3: 0x4DBA,
    data4: [0xA8, 0x29, 0x25, 0x3C, 0x83, 0xD1, 0xB3, 0x87],
};

#[repr(C)]
struct DxgiAdapterDesc {
    description: [u16; 128],
    vendor_id: u32,
    device_id: u32,
    sub_sys_id: u32,
    revision: u32,
    dedicated_video_memory: usize,
    dedicated_system_memory: usize,
    shared_system_memory: usize,
    adapter_luid: [u32; 2],
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<DxgiAdapterDesc>() == 304);

type CreateDxgiFactory1Fn =
    unsafe extern "system" fn(riid: *const RawGuid, factory: *mut *mut c_void) -> i32;

/// Queries the primary DXGI adapter's dedicated video memory once to size the viewer tile cache.
fn query_vram_tile_budget() -> usize {
    static BUDGET: OnceLock<usize> = OnceLock::new();
    *BUDGET.get_or_init(|| unsafe {
        let Ok(hmod) = LoadLibraryExW(
            w!("dxgi.dll"),
            HANDLE::default(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        ) else {
            return DEFAULT_VRAM_TILE_BYTES;
        };
        let Some(proc) = GetProcAddress(hmod, PCSTR(b"CreateDXGIFactory1\0".as_ptr())) else {
            return DEFAULT_VRAM_TILE_BYTES;
        };
        let create_factory: CreateDxgiFactory1Fn = std::mem::transmute(proc);
        let mut raw_factory: *mut c_void = ptr::null_mut();
        if create_factory(&IID_IDXGI_FACTORY1, &mut raw_factory) < 0 {
            return DEFAULT_VRAM_TILE_BYTES;
        }
        let Some(factory) = ComObj::from_raw(raw_factory) else {
            return DEFAULT_VRAM_TILE_BYTES;
        };
        // IDXGIFactory::EnumAdapters = slot 7
        let enum_adapters: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
            std::mem::transmute(vtable_entry(factory.as_ptr(), 7));
        let mut raw_adapter: *mut c_void = ptr::null_mut();
        if enum_adapters(factory.as_ptr(), 0, &mut raw_adapter) < 0 {
            return DEFAULT_VRAM_TILE_BYTES;
        }
        let Some(adapter) = ComObj::from_raw(raw_adapter) else {
            return DEFAULT_VRAM_TILE_BYTES;
        };
        // IDXGIAdapter::GetDesc = slot 8
        let get_desc: unsafe extern "system" fn(*mut c_void, *mut DxgiAdapterDesc) -> i32 =
            std::mem::transmute(vtable_entry(adapter.as_ptr(), 8));
        let mut desc: DxgiAdapterDesc = std::mem::zeroed();
        if get_desc(adapter.as_ptr(), &mut desc) < 0 {
            return DEFAULT_VRAM_TILE_BYTES;
        }
        let dedicated = desc.dedicated_video_memory;
        if dedicated >= 512 * 1024 * 1024 {
            (dedicated / 8).clamp(MIN_VRAM_TILE_BYTES, MAX_VRAM_TILE_BYTES)
        } else {
            MIN_VRAM_TILE_BYTES
        }
    })
}

#[inline]
fn tile_byte_size(bmp: &D2dBitmap) -> usize {
    (bmp.width as usize)
        .saturating_mul(bmp.height as usize)
        .saturating_mul(4)
}

struct ViewerTile {
    bmp: D2dBitmap,
    synced_epoch: u64,
    synced_ptr: usize,
    synced_len: usize,
    last_used_frame: u64,
}

struct TiledSurfaceSlot {
    img_w: u32,
    img_h: u32,
    is_bgra: bool,
    tile_size: u32,
    tiles: HashMap<(u32, u32), ViewerTile>,
}

impl TiledSurfaceSlot {
    fn new() -> Self {
        Self {
            img_w: 0,
            img_h: 0,
            is_bgra: false,
            tile_size: 0,
            tiles: HashMap::new(),
        }
    }
}

fn clear_tiled_slot(slot: &mut TiledSurfaceSlot, vram_bytes: &mut usize) {
    let mut freed = 0usize;
    for tile in slot.tiles.values() {
        freed = freed.saturating_add(tile_byte_size(&tile.bmp));
    }
    slot.tiles.clear();
    slot.img_w = 0;
    slot.img_h = 0;
    slot.is_bgra = false;
    slot.tile_size = 0;
    *vram_bytes = vram_bytes.saturating_sub(freed);
}

fn evict_oldest_offscreen_tile(
    slots: &mut [TiledSurfaceSlot; VIEWER_SLOT_COUNT],
    vram_bytes: &mut usize,
    frame_id: u64,
) -> bool {
    let mut oldest: Option<(usize, (u32, u32), u64)> = None;
    for (si, slot) in slots.iter().enumerate() {
        for (&coord, tile) in &slot.tiles {
            if tile.last_used_frame != frame_id {
                let age = frame_id.wrapping_sub(tile.last_used_frame);
                if oldest.is_none_or(|(_, _, best_age)| age > best_age) {
                    oldest = Some((si, coord, age));
                }
            }
        }
    }
    let Some((si, coord, _)) = oldest else {
        return false;
    };
    if let Some(removed) = slots[si].tiles.remove(&coord) {
        *vram_bytes = vram_bytes.saturating_sub(tile_byte_size(&removed.bmp));
    }
    true
}

#[inline]
fn surface_raw_meta(src: &PixelSurface) -> (usize, usize, bool) {
    match &src.pixels {
        PixelBuffer::Bgr24(v) => (v.as_ptr() as usize, v.len(), false),
        PixelBuffer::Bgra32(v) => (v.as_ptr() as usize, v.len(), true),
    }
}

/// Maps `(dst_rect, clip_rect)` into unrotated surface screen space for tile culling.
fn unrotate_clip_for_tiles(
    dst_rect: RECT,
    clip_rect: RECT,
    rot_quarters: u8,
) -> Option<(RECT, RECT)> {
    let vis_l = dst_rect.left.max(clip_rect.left);
    let vis_t = dst_rect.top.max(clip_rect.top);
    let vis_r = dst_rect.right.min(clip_rect.right);
    let vis_b = dst_rect.bottom.min(clip_rect.bottom);
    if vis_r <= vis_l || vis_b <= vis_t {
        return None;
    }
    let rq = rot_quarters & 3;
    if rq == 0 {
        return Some((
            dst_rect,
            RECT {
                left: vis_l,
                top: vis_t,
                right: vis_r,
                bottom: vis_b,
            },
        ));
    }
    let cx = (dst_rect.left as f64 + dst_rect.right as f64) * 0.5;
    let cy = (dst_rect.top as f64 + dst_rect.bottom as f64) * 0.5;
    let unrot_dst = if (rq & 1) == 1 {
        let half_w = (dst_rect.bottom as f64 - dst_rect.top as f64) * 0.5;
        let half_h = (dst_rect.right as f64 - dst_rect.left as f64) * 0.5;
        RECT {
            left: (cx - half_w)
                .floor()
                .clamp(i32::MIN as f64, i32::MAX as f64) as i32,
            top: (cy - half_h)
                .floor()
                .clamp(i32::MIN as f64, i32::MAX as f64) as i32,
            right: (cx + half_w)
                .ceil()
                .clamp(i32::MIN as f64, i32::MAX as f64) as i32,
            bottom: (cy + half_h)
                .ceil()
                .clamp(i32::MIN as f64, i32::MAX as f64) as i32,
        }
    } else {
        dst_rect
    };
    let inv = |x: f64, y: f64| -> (f64, f64) {
        match rq {
            1 => (cx + (y - cy), cy - (x - cx)),
            2 => (2.0 * cx - x, 2.0 * cy - y),
            3 => (cx - (y - cy), cy + (x - cx)),
            _ => (x, y),
        }
    };
    let (x0, y0) = inv(vis_l as f64, vis_t as f64);
    let (x1, y1) = inv(vis_r as f64, vis_b as f64);
    let unrot_clip = RECT {
        left: x0
            .min(x1)
            .floor()
            .clamp(i32::MIN as f64, i32::MAX as f64) as i32,
        top: y0
            .min(y1)
            .floor()
            .clamp(i32::MIN as f64, i32::MAX as f64) as i32,
        right: x0
            .max(x1)
            .ceil()
            .clamp(i32::MIN as f64, i32::MAX as f64) as i32,
        bottom: y0
            .max(y1)
            .ceil()
            .clamp(i32::MIN as f64, i32::MAX as f64) as i32,
    };
    Some((unrot_dst, unrot_clip))
}

pub(crate) fn visible_tile_range(
    img_w: u32,
    img_h: u32,
    tile_size: u32,
    dst_rect: RECT,
    viewport_rect: RECT,
) -> Option<(u32, u32, u32, u32)> {
    if img_w == 0 || img_h == 0 || tile_size == 0 {
        return None;
    }
    let vis_l = dst_rect.left.max(viewport_rect.left);
    let vis_t = dst_rect.top.max(viewport_rect.top);
    let vis_r = dst_rect.right.min(viewport_rect.right);
    let vis_b = dst_rect.bottom.min(viewport_rect.bottom);
    if vis_r <= vis_l || vis_b <= vis_t {
        return None;
    }
    let dst_w_f = (dst_rect.right as i64 - dst_rect.left as i64).max(1) as f64;
    let dst_h_f = (dst_rect.bottom as i64 - dst_rect.top as i64).max(1) as f64;
    let inv_sx = img_w as f64 / dst_w_f;
    let inv_sy = img_h as f64 / dst_h_f;
    let ix_min = (((vis_l as i64 - dst_rect.left as i64) as f64 * inv_sx) - 2.0)
        .floor()
        .max(0.0) as u32;
    let iy_min = (((vis_t as i64 - dst_rect.top as i64) as f64 * inv_sy) - 2.0)
        .floor()
        .max(0.0) as u32;
    let ix_max = (((vis_r as i64 - dst_rect.left as i64) as f64 * inv_sx) + 2.0)
        .ceil()
        .clamp(0.0, img_w as f64) as u32;
    let iy_max = (((vis_b as i64 - dst_rect.top as i64) as f64 * inv_sy) + 2.0)
        .ceil()
        .clamp(0.0, img_h as f64) as u32;
    if ix_max <= ix_min || iy_max <= iy_min {
        return None;
    }
    Some((
        ix_min / tile_size,
        iy_min / tile_size,
        (ix_max - 1) / tile_size,
        (iy_max - 1) / tile_size,
    ))
}

/// Reusable small GDI 32-bit DIB paired with an opaque `ID2D1Bitmap` (`D2D1_ALPHA_MODE_IGNORE`)
/// for crisp ClearType chrome/overlay strips uploaded only when their content key changes.
pub(crate) struct GdiD2dStrip {
    dc: HDC,
    hbmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
    gpu: Option<D2dBitmap>,
    content_hash: u64,
    valid: bool,
}

impl GdiD2dStrip {
    pub(crate) fn new() -> Self {
        Self {
            dc: HDC::default(),
            hbmp: HBITMAP::default(),
            old: HGDIOBJ::default(),
            bits: ptr::null_mut(),
            w: 0,
            h: 0,
            gpu: None,
            content_hash: 0,
            valid: false,
        }
    }

    pub(crate) fn release_gpu(&mut self) {
        self.gpu = None;
        self.valid = false;
    }

    pub(crate) unsafe fn destroy_all(&mut self) {
        self.gpu = None;
        self.valid = false;
        if !self.dc.0.is_null() {
            if !self.old.0.is_null() {
                SelectObject(self.dc, self.old);
                self.old = HGDIOBJ::default();
            }
            if !self.hbmp.0.is_null() {
                let _ = DeleteObject(self.hbmp);
                self.hbmp = HBITMAP::default();
            }
            let _ = DeleteDC(self.dc);
            self.dc = HDC::default();
        }
        self.bits = ptr::null_mut();
        self.w = 0;
        self.h = 0;
    }

    pub(crate) unsafe fn ensure_dib(&mut self, ref_dc: HDC, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        if !self.dc.0.is_null() && !self.bits.is_null() && self.w == w && self.h == h {
            return true;
        }
        self.destroy_all();

        let dc = CreateCompatibleDC(ref_dc);
        if dc.0.is_null() {
            return false;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits_ptr: *mut c_void = ptr::null_mut();
        let Ok(hbmp) = CreateDIBSection(
            dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            HANDLE::default(),
            0,
        ) else {
            let _ = DeleteDC(dc);
            return false;
        };
        if hbmp.0.is_null() || bits_ptr.is_null() {
            if !hbmp.0.is_null() {
                let _ = DeleteObject(hbmp);
            }
            let _ = DeleteDC(dc);
            return false;
        }
        let old = SelectObject(dc, hbmp);
        let _ = SetBkMode(dc, TRANSPARENT);
        self.dc = dc;
        self.hbmp = hbmp;
        self.old = old;
        self.bits = bits_ptr.cast::<u32>();
        self.w = w;
        self.h = h;
        self.valid = false;
        true
    }

    #[inline]
    pub(crate) fn matches_cache(&self, w: i32, h: i32, hash: u64) -> bool {
        self.valid && self.w == w && self.h == h && self.content_hash == hash && self.gpu.is_some()
    }

    #[inline]
    pub(crate) fn dc(&self) -> HDC {
        self.dc
    }

    #[inline]
    pub(crate) unsafe fn pixels_mut(&mut self) -> &mut [u32] {
        let len = (self.w.max(0) as usize).saturating_mul(self.h.max(0) as usize);
        if self.bits.is_null() || len == 0 {
            &mut []
        } else {
            std::slice::from_raw_parts_mut(self.bits, len)
        }
    }

    pub(crate) unsafe fn upload(&mut self, target: &D2dHwndTarget, hash: u64) -> Result<(), i32> {
        let _ = GdiFlush();
        let uw = self.w.max(0) as u32;
        let uh = self.h.max(0) as u32;
        if uw == 0 || uh == 0 || self.bits.is_null() {
            return Err(-1);
        }
        let pitch = uw.checked_mul(4).ok_or(-1)?;
        let reuse = self
            .gpu
            .as_ref()
            .is_some_and(|b| b.width == uw && b.height == uh && !b.has_alpha);
        if reuse {
            if let Some(ref bmp) = self.gpu {
                let hr = bmp.copy_from_memory(self.bits.cast::<c_void>(), pitch);
                if hr < 0 {
                    return Err(hr);
                }
            }
        } else {
            self.gpu = None;
            let bmp = target.create_bitmap(uw, uh, self.bits.cast::<c_void>(), pitch, false)?;
            self.gpu = Some(bmp);
        }
        self.content_hash = hash;
        self.valid = true;
        Ok(())
    }

    #[inline]
    pub(crate) fn gpu_bitmap(&self) -> Option<&D2dBitmap> {
        self.gpu.as_ref()
    }
}

impl Drop for GdiD2dStrip {
    fn drop(&mut self) {
        unsafe {
            self.destroy_all();
        }
    }
}

#[inline(always)]
pub(crate) const fn div255_round(x: u32) -> u32 {
    let t = x + 128;
    (t + (t >> 8)) >> 8
}

/// Prepares a single tile (`px0..px0+tw`, `py0..py0+th`) of `src` for `ID2D1Bitmap` upload.
/// For opaque `BGRA32` tiles, returns a direct pointer into `src` with `pitch = src.width * 4`
/// (zero CPU copy, zero scratch allocation, and `has_alpha = false`).
/// For tiles containing transparency, switches into `scratch` at the first non-opaque pixel,
/// bulk-copying the already-verified opaque prefix in a single pass.
unsafe fn pack_surface_tile_for_d2d(
    src: &PixelSurface,
    px0: u32,
    py0: u32,
    tw: u32,
    th: u32,
    scratch: &mut Vec<u8>,
) -> Option<(*const c_void, u32, bool)> {
    let img_w = src.width as usize;
    let img_h = src.height as usize;
    let x0 = px0 as usize;
    let y0 = py0 as usize;
    let w = tw as usize;
    let h = th as usize;
    if w == 0 || h == 0 || x0.checked_add(w)? > img_w || y0.checked_add(h)? > img_h {
        return None;
    }
    let total_px = img_w.checked_mul(img_h)?;
    let tile_bytes = w.checked_mul(h)?.checked_mul(4)?;
    let tile_pitch = u32::try_from(w.checked_mul(4)?).ok()?;

    match &src.pixels {
        PixelBuffer::Bgr24(data) => {
            if data.len() < total_px.checked_mul(3)? {
                return None;
            }
            if scratch.len() < tile_bytes {
                scratch.resize(tile_bytes, 0);
            }
            let src_stride = img_w.checked_mul(3)?;
            let dst_stride = w.checked_mul(4)?;
            let out = &mut scratch[..tile_bytes];
            for row in 0..h {
                let s_off = (y0 + row) * src_stride + x0 * 3;
                let s_row = &data[s_off..s_off + w * 3];
                let d_off = row * dst_stride;
                let d_row = &mut out[d_off..d_off + dst_stride];
                for (dst, src_px) in d_row.chunks_exact_mut(4).zip(s_row.chunks_exact(3)) {
                    let packed = 0xFF00_0000u32
                        | (src_px[0] as u32)
                        | ((src_px[1] as u32) << 8)
                        | ((src_px[2] as u32) << 16);
                    dst.copy_from_slice(&packed.to_ne_bytes());
                }
            }
            Some((scratch.as_ptr().cast::<c_void>(), tile_pitch, false))
        }
        PixelBuffer::Bgra32(data) => {
            if data.len() < total_px.checked_mul(4)? {
                return None;
            }
            let src_stride = img_w.checked_mul(4)?;
            let src_pitch = u32::try_from(src_stride).ok()?;
            let dst_stride = w.checked_mul(4)?;

            #[inline(always)]
            fn find_non_opaque_col(row: &[u8]) -> Option<usize> {
                let mut col = 0usize;
                let chunks = row.chunks_exact(16);
                let rem_start = chunks.len() * 16;
                for c in chunks {
                    let p0 = u32::from_ne_bytes([c[0], c[1], c[2], c[3]]);
                    let p1 = u32::from_ne_bytes([c[4], c[5], c[6], c[7]]);
                    let p2 = u32::from_ne_bytes([c[8], c[9], c[10], c[11]]);
                    let p3 = u32::from_ne_bytes([c[12], c[13], c[14], c[15]]);
                    if (p0 & p1 & p2 & p3) < 0xFF00_0000 {
                        for k in 0..4 {
                            if c[k * 4 + 3] != 0xFF {
                                return Some(col + k);
                            }
                        }
                    }
                    col += 4;
                }
                for px in row[rem_start..].chunks_exact(4) {
                    if px[3] != 0xFF {
                        return Some(col);
                    }
                    col += 1;
                }
                None
            }

            #[inline(always)]
            fn premul_row(src_bytes: &[u8], dst_bytes: &mut [u8]) {
                for (dst, src_px) in dst_bytes.chunks_exact_mut(4).zip(src_bytes.chunks_exact(4)) {
                    let a = src_px[3] as u32;
                    if a == 255 {
                        dst.copy_from_slice(src_px);
                    } else if a == 0 {
                        dst.fill(0);
                    } else {
                        dst[0] = div255_round(src_px[0] as u32 * a) as u8;
                        dst[1] = div255_round(src_px[1] as u32 * a) as u8;
                        dst[2] = div255_round(src_px[2] as u32 * a) as u8;
                        dst[3] = a as u8;
                    }
                }
            }

            let mut first_alpha: Option<(usize, usize)> = None;
            for row in 0..h {
                let s_off = (y0 + row) * src_stride + x0 * 4;
                let s_row = &data[s_off..s_off + dst_stride];
                if let Some(col) = find_non_opaque_col(s_row) {
                    first_alpha = Some((row, col));
                    break;
                }
            }

            let Some((first_row, first_col)) = first_alpha else {
                let start_ptr = data.as_ptr().add(y0 * src_stride + x0 * 4);
                return Some((start_ptr.cast::<c_void>(), src_pitch, false));
            };

            if scratch.len() < tile_bytes {
                scratch.resize(tile_bytes, 0);
            }
            let out = &mut scratch[..tile_bytes];

            // Bulk-copy the already-verified opaque rows.
            for row in 0..first_row {
                let s_off = (y0 + row) * src_stride + x0 * 4;
                let d_off = row * dst_stride;
                out[d_off..d_off + dst_stride].copy_from_slice(&data[s_off..s_off + dst_stride]);
            }
            // Copy opaque prefix of first_row, then premultiply the remainder.
            {
                let s_off = (y0 + first_row) * src_stride + x0 * 4;
                let d_off = first_row * dst_stride;
                let prefix_bytes = first_col * 4;
                if prefix_bytes > 0 {
                    out[d_off..d_off + prefix_bytes]
                        .copy_from_slice(&data[s_off..s_off + prefix_bytes]);
                }
                premul_row(
                    &data[s_off + prefix_bytes..s_off + dst_stride],
                    &mut out[d_off + prefix_bytes..d_off + dst_stride],
                );
            }
            for row in (first_row + 1)..h {
                let s_off = (y0 + row) * src_stride + x0 * 4;
                let d_off = row * dst_stride;
                premul_row(
                    &data[s_off..s_off + dst_stride],
                    &mut out[d_off..d_off + dst_stride],
                );
            }
            Some((scratch.as_ptr().cast::<c_void>(), tile_pitch, true))
        }
    }
}

/// Hardware-accelerated Direct2D 1.0 (`ID2D1HwndRenderTarget`) renderer for Image Viewer.
/// NOTE: Field declaration order guarantees all device-dependent child COM resources drop
/// before `target`, and `target` drops before `factory`.
pub(super) struct ViewerD2dRenderer {
    solid_brush: Option<D2dSolidBrush>,
    checker_brush: Option<D2dBitmapBrush>,
    checker_bmp: Option<D2dBitmap>,
    checker_tile: i32,
    /// Surface slots: `0 = proxy_a`, `1 = full_a`, `2 = anim_a`, `3 = proxy_b`, `4 = full_b`,
    /// `5 = full_mip_a`, `6 = full_mip_b`.
    slots: [TiledSurfaceSlot; VIEWER_SLOT_COUNT],
    vram_tile_bytes: usize,
    vram_tile_budget: usize,
    tile_frame: u64,
    pub(super) topbar_strip: GdiD2dStrip,
    pub(super) status_strip: GdiD2dStrip,
    pub(super) badge_a_strip: GdiD2dStrip,
    pub(super) badge_b_strip: GdiD2dStrip,
    pub(super) meta_strip: GdiD2dStrip,
    pub(super) tooltip_strip: GdiD2dStrip,
    upload_scratch: Vec<u8>,
    target_w: u32,
    target_h: u32,
    max_bitmap_size: u32,
    has_succeeded_once: bool,
    pub(super) target: Option<D2dHwndTarget>,
    factory: D2dFactory,
}

impl ViewerD2dRenderer {
    pub(super) unsafe fn new() -> Option<Self> {
        let factory = D2dFactory::create()?;
        Some(Self {
            solid_brush: None,
            checker_brush: None,
            checker_bmp: None,
            checker_tile: 0,
            slots: [
                TiledSurfaceSlot::new(),
                TiledSurfaceSlot::new(),
                TiledSurfaceSlot::new(),
                TiledSurfaceSlot::new(),
                TiledSurfaceSlot::new(),
                TiledSurfaceSlot::new(),
                TiledSurfaceSlot::new(),
            ],
            vram_tile_bytes: 0,
            vram_tile_budget: query_vram_tile_budget(),
            tile_frame: 0,
            topbar_strip: GdiD2dStrip::new(),
            status_strip: GdiD2dStrip::new(),
            badge_a_strip: GdiD2dStrip::new(),
            badge_b_strip: GdiD2dStrip::new(),
            meta_strip: GdiD2dStrip::new(),
            tooltip_strip: GdiD2dStrip::new(),
            upload_scratch: Vec::new(),
            target_w: 0,
            target_h: 0,
            max_bitmap_size: 0,
            has_succeeded_once: false,
            target: None,
            factory,
        })
    }

    #[inline]
    pub(super) fn begin_frame(&mut self) {
        self.tile_frame = self.tile_frame.wrapping_add(1);
    }

    #[inline]
    pub(super) fn release_slot(&mut self, slot_id: u8) {
        let idx = (slot_id as usize).min(self.slots.len() - 1);
        clear_tiled_slot(&mut self.slots[idx], &mut self.vram_tile_bytes);
    }

    pub(super) fn release_device_resources(&mut self) {
        self.solid_brush = None;
        self.checker_brush = None;
        self.checker_bmp = None;
        self.checker_tile = 0;
        for slot in &mut self.slots {
            clear_tiled_slot(slot, &mut self.vram_tile_bytes);
        }
        self.vram_tile_bytes = 0;
        self.topbar_strip.release_gpu();
        self.status_strip.release_gpu();
        self.badge_a_strip.release_gpu();
        self.badge_b_strip.release_gpu();
        self.meta_strip.release_gpu();
        self.tooltip_strip.release_gpu();
        self.target = None;
        self.target_w = 0;
        self.target_h = 0;
        self.max_bitmap_size = 0;
    }

    pub(super) fn trim_transient_buffers(&mut self) {
        self.upload_scratch = Vec::new();
    }

    pub(super) unsafe fn ensure_target(&mut self, hwnd: HWND, w: u32, h: u32) -> bool {
        let w = w.max(1);
        let h = h.max(1);
        if let Some(ref target) = self.target {
            if self.target_w != w || self.target_h != h {
                let hr = target.resize(w, h);
                if hr < 0 {
                    self.release_device_resources();
                } else {
                    self.target_w = w;
                    self.target_h = h;
                    return true;
                }
            } else {
                return true;
            }
        }

        let Some(target) = self.factory.create_hwnd_render_target(hwnd, w, h) else {
            return false;
        };
        let Some(solid) = target.create_solid_brush(D2dColorF {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        }) else {
            return false;
        };
        self.max_bitmap_size = target.get_maximum_bitmap_size().max(2048);
        self.solid_brush = Some(solid);
        self.target = Some(target);
        self.target_w = w;
        self.target_h = h;
        self.has_succeeded_once = true;
        true
    }

    #[inline]
    pub(super) fn has_succeeded_once(&self) -> bool {
        self.has_succeeded_once
    }

    pub(super) unsafe fn resize_if_ready(&mut self, w: u32, h: u32) {
        let w = w.max(1);
        let h = h.max(1);
        if let Some(ref target) = self.target {
            if self.target_w != w || self.target_h != h {
                if target.resize(w, h) < 0 {
                    self.release_device_resources();
                } else {
                    self.target_w = w;
                    self.target_h = h;
                }
            }
        }
    }

    #[inline]
    pub(super) fn max_bitmap_size(&self) -> u32 {
        self.max_bitmap_size
    }

    #[inline]
    pub(super) unsafe fn is_occluded(&self) -> bool {
        self.target
            .as_ref()
            .is_some_and(|t| (t.check_window_state() & D2D1_WINDOW_STATE_OCCLUDED) != 0)
    }

    #[inline]
    pub(super) fn drop_unused_caches(
        &mut self,
        has_full_a: bool,
        has_anim_a: bool,
        has_compare: bool,
        has_full_b: bool,
        show_metadata: bool,
        has_tooltip: bool,
    ) {
        if !has_full_a {
            clear_tiled_slot(&mut self.slots[1], &mut self.vram_tile_bytes);
            clear_tiled_slot(&mut self.slots[5], &mut self.vram_tile_bytes);
        }
        if has_anim_a {
            clear_tiled_slot(&mut self.slots[0], &mut self.vram_tile_bytes);
        } else {
            clear_tiled_slot(&mut self.slots[2], &mut self.vram_tile_bytes);
        }
        if !has_compare {
            clear_tiled_slot(&mut self.slots[3], &mut self.vram_tile_bytes);
            clear_tiled_slot(&mut self.slots[4], &mut self.vram_tile_bytes);
            clear_tiled_slot(&mut self.slots[6], &mut self.vram_tile_bytes);
            unsafe {
                self.badge_a_strip.destroy_all();
                self.badge_b_strip.destroy_all();
            }
        } else if !has_full_b {
            clear_tiled_slot(&mut self.slots[4], &mut self.vram_tile_bytes);
            clear_tiled_slot(&mut self.slots[6], &mut self.vram_tile_bytes);
        }
        if !show_metadata {
            unsafe {
                self.meta_strip.destroy_all();
            }
        }
        if !has_tooltip {
            unsafe {
                self.tooltip_strip.destroy_all();
            }
        }
    }

    unsafe fn ensure_checker_brush(
        &mut self,
        tile: i32,
        col_a: COLORREF,
        col_b: COLORREF,
    ) -> bool {
        let tile = tile.clamp(4, 64);
        if self.checker_brush.is_some() && self.checker_tile == tile {
            return true;
        }
        let Some(ref target) = self.target else {
            return false;
        };
        let dim = (tile as usize) * 2;
        let pa = pack_colorref_bgra(col_a);
        let pb = pack_colorref_bgra(col_b);
        let mut pixels = vec![0u32; dim * dim];
        for y in 0..dim {
            let ry = (y / tile as usize) & 1;
            let row = y * dim;
            for x in 0..dim {
                let rx = (x / tile as usize) & 1;
                pixels[row + x] = if (rx ^ ry) == 0 { pa } else { pb };
            }
        }
        let pitch = (dim * 4) as u32;
        let Ok(bmp) = target.create_bitmap(
            dim as u32,
            dim as u32,
            pixels.as_ptr().cast::<c_void>(),
            pitch,
            false,
        ) else {
            return false;
        };
        let Some(brush) = target.create_bitmap_brush_wrap_nearest(&bmp) else {
            return false;
        };
        self.checker_brush = None;
        self.checker_bmp = Some(bmp);
        self.checker_brush = Some(brush);
        self.checker_tile = tile;
        true
    }

    /// Ensures visible tiles of `slot_id` (`0 = proxy_a`, `1 = full_a`, `2 = anim_a`, `3 = proxy_b`,
    /// `4 = full_b`, `5 = full_mip_a`, `6 = full_mip_b`) are uploaded to GPU VRAM, reusing matching
    /// bitmaps in-place and evicting LRU offscreen tiles across all slots if VRAM exceeds
    /// `self.vram_tile_budget`.
    pub(super) unsafe fn sync_surface_slot(
        &mut self,
        slot_id: u8,
        epoch: u64,
        src: &PixelSurface,
        dst_rect: RECT,
        clip_rect: RECT,
        rot_quarters: u8,
    ) -> Result<(), i32> {
        if !src.is_valid() {
            return Err(-1);
        }
        let Some(ref target) = self.target else {
            return Err(-1);
        };
        let tile_size = self.max_bitmap_size.clamp(512, TILE_SIZE_MAX);
        let (data_ptr, data_len, is_bgra) = surface_raw_meta(src);
        let slot_idx = (slot_id as usize).min(self.slots.len() - 1);

        {
            let slot = &mut self.slots[slot_idx];
            if slot.img_w != src.width
                || slot.img_h != src.height
                || slot.is_bgra != is_bgra
                || slot.tile_size != tile_size
            {
                clear_tiled_slot(slot, &mut self.vram_tile_bytes);
                slot.img_w = src.width;
                slot.img_h = src.height;
                slot.is_bgra = is_bgra;
                slot.tile_size = tile_size;
            }
        }

        let Some((unrot_dst, unrot_clip)) =
            unrotate_clip_for_tiles(dst_rect, clip_rect, rot_quarters)
        else {
            return Ok(());
        };
        let Some((tx0, ty0, tx1, ty1)) =
            visible_tile_range(src.width, src.height, tile_size, unrot_dst, unrot_clip)
        else {
            return Ok(());
        };

        let frame_id = self.tile_frame;
        let mut upload_err: Option<i32> = None;

        'tiles: for ty in ty0..=ty1 {
            let py0 = ty * tile_size;
            let th = (src.height - py0).min(tile_size);
            for tx in tx0..=tx1 {
                let px0 = tx * tile_size;
                let tw = (src.width - px0).min(tile_size);
                let coord = (tx, ty);

                if let Some(tile) = self.slots[slot_idx].tiles.get_mut(&coord) {
                    if tile.synced_epoch == epoch
                        && tile.synced_ptr == data_ptr
                        && tile.synced_len == data_len
                    {
                        tile.last_used_frame = frame_id;
                        continue;
                    }
                }

                let Some((upload_ptr, pitch, has_alpha)) =
                    pack_surface_tile_for_d2d(src, px0, py0, tw, th, &mut self.upload_scratch)
                else {
                    upload_err = Some(-1);
                    break 'tiles;
                };

                let can_reuse = self.slots[slot_idx].tiles.get(&coord).is_some_and(|t| {
                    t.bmp.width == tw && t.bmp.height == th && t.bmp.has_alpha == has_alpha
                });
                if can_reuse {
                    if let Some(tile) = self.slots[slot_idx].tiles.get_mut(&coord) {
                        let hr = tile.bmp.copy_from_memory(upload_ptr, pitch);
                        if hr < 0 {
                            let bytes = tile_byte_size(&tile.bmp);
                            self.slots[slot_idx].tiles.remove(&coord);
                            self.vram_tile_bytes = self.vram_tile_bytes.saturating_sub(bytes);
                            upload_err = Some(hr);
                            break 'tiles;
                        }
                        tile.synced_epoch = epoch;
                        tile.synced_ptr = data_ptr;
                        tile.synced_len = data_len;
                        tile.last_used_frame = frame_id;
                    }
                } else {
                    if let Some(old) = self.slots[slot_idx].tiles.remove(&coord) {
                        self.vram_tile_bytes =
                            self.vram_tile_bytes.saturating_sub(tile_byte_size(&old.bmp));
                    }
                    let mut created =
                        target.create_bitmap(tw, th, upload_ptr, pitch, has_alpha);
                    let mut retries = 0usize;
                    while let Err(hr) = created {
                        if hr == D2DERR_RECREATE_TARGET || retries >= 64 {
                            break;
                        }
                        if !evict_oldest_offscreen_tile(
                            &mut self.slots,
                            &mut self.vram_tile_bytes,
                            frame_id,
                        ) {
                            break;
                        }
                        retries += 1;
                        created = target.create_bitmap(tw, th, upload_ptr, pitch, has_alpha);
                    }
                    match created {
                        Ok(bmp) => {
                            let bytes = tile_byte_size(&bmp);
                            self.vram_tile_bytes = self.vram_tile_bytes.saturating_add(bytes);
                            self.slots[slot_idx].tiles.insert(
                                coord,
                                ViewerTile {
                                    bmp,
                                    synced_epoch: epoch,
                                    synced_ptr: data_ptr,
                                    synced_len: data_len,
                                    last_used_frame: frame_id,
                                },
                            );
                        }
                        Err(hr) => {
                            upload_err = Some(hr);
                            break 'tiles;
                        }
                    }
                }
            }
        }

        // Keep up to 1 tile (`16 MiB`) during active panning; `trim_transient_buffers` frees it on idle.
        if self.upload_scratch.capacity() > MAX_ACTIVE_SCRATCH_BYTES {
            self.upload_scratch = Vec::new();
        }

        // Evict least-recently-used offscreen tiles across all slots above `self.vram_tile_budget`.
        while self.vram_tile_bytes > self.vram_tile_budget {
            if !evict_oldest_offscreen_tile(
                &mut self.slots,
                &mut self.vram_tile_bytes,
                frame_id,
            ) {
                break;
            }
        }

        match upload_err {
            Some(hr) => Err(hr),
            None => Ok(()),
        }
    }

    #[inline]
    pub(super) unsafe fn begin_draw(&self, bg: COLORREF) {
        if let Some(ref target) = self.target {
            target.begin_draw();
            target.clear(colorref_to_d2d(bg, 1.0));
        }
    }

    #[inline]
    pub(super) unsafe fn end_draw(&self) -> i32 {
        self.target.as_ref().map_or(-1, |t| t.end_draw())
    }

    #[inline]
    pub(super) unsafe fn push_clip(&self, rect: RECT) {
        if let Some(ref target) = self.target {
            let rf = D2dRectF::from_rect(rect);
            target.push_axis_aligned_clip(&rf, D2D1_AA_ALIASED);
        }
    }

    #[inline]
    pub(super) unsafe fn pop_clip(&self) {
        if let Some(ref target) = self.target {
            target.pop_axis_aligned_clip();
        }
    }

    #[inline]
    pub(super) unsafe fn set_aa(&self, mode: u32) {
        if let Some(ref target) = self.target {
            target.set_antialias_mode(mode);
        }
    }

    pub(super) unsafe fn draw_surface_slot(
        &mut self,
        slot_id: u8,
        dst_rect: RECT,
        clip_rect: RECT,
        rot_quarters: u8,
        interp_mode: u32,
        checkerboard: bool,
        tile: i32,
        col_checker_a: COLORREF,
        col_checker_b: COLORREF,
    ) {
        let slot_idx = (slot_id as usize).min(self.slots.len() - 1);
        let (img_w, img_h, tile_size) = {
            let slot = &self.slots[slot_idx];
            (slot.img_w, slot.img_h, slot.tile_size)
        };
        if img_w == 0 || img_h == 0 || tile_size == 0 {
            return;
        }
        let Some((unrot_dst_i, unrot_clip)) =
            unrotate_clip_for_tiles(dst_rect, clip_rect, rot_quarters)
        else {
            return;
        };
        let Some((tx0, ty0, tx1, ty1)) =
            visible_tile_range(img_w, img_h, tile_size, unrot_dst_i, unrot_clip)
        else {
            return;
        };

        let any_alpha = if checkerboard {
            let slot = &self.slots[slot_idx];
            let mut found = false;
            'scan: for ty in ty0..=ty1 {
                for tx in tx0..=tx1 {
                    if slot.tiles.get(&(tx, ty)).is_some_and(|t| t.bmp.has_alpha) {
                        found = true;
                        break 'scan;
                    }
                }
            }
            found
        } else {
            false
        };
        let checker_ready =
            any_alpha && self.ensure_checker_brush(tile, col_checker_a, col_checker_b);

        let Some(ref target) = self.target else {
            return;
        };
        let slot = &self.slots[slot_idx];
        let rq = rot_quarters & 3;
        let dst_f = D2dRectF::from_rect(dst_rect);
        let cx = (dst_f.left + dst_f.right) * 0.5;
        let cy = (dst_f.top + dst_f.bottom) * 0.5;
        let unrot_dst_f = if (rq & 1) == 1 {
            let half_w = (dst_f.bottom - dst_f.top) * 0.5;
            let half_h = (dst_f.right - dst_f.left) * 0.5;
            D2dRectF {
                left: cx - half_w,
                top: cy - half_h,
                right: cx + half_w,
                bottom: cy + half_h,
            }
        } else {
            dst_f
        };
        let dst_w_f = (unrot_dst_f.right - unrot_dst_f.left).max(1.0);
        let dst_h_f = (unrot_dst_f.bottom - unrot_dst_f.top).max(1.0);
        let sx_scale = dst_w_f / img_w as f32;
        let sy_scale = dst_h_f / img_h as f32;
        let snap_edges = dst_w_f < img_w as f32 * 0.999 || dst_h_f < img_h as f32 * 0.999;

        if checker_ready {
            if let Some(ref brush) = self.checker_brush {
                let period = (self.checker_tile * 2).max(8);
                let tx = (unrot_dst_f.left.round() as i32).rem_euclid(period) as f32;
                let ty = (unrot_dst_f.top.round() as i32).rem_euclid(period) as f32;
                let xform = D2dMatrix3x2F::translation(tx, ty);
                brush.set_transform(&xform);
            }
        }

        if rq != 0 {
            let rot_m = D2dMatrix3x2F::rotate_quarters_around(rq, cx, cy);
            target.set_transform(&rot_m);
        }

        for ty in ty0..=ty1 {
            let py0 = ty * tile_size;
            let th = (img_h - py0).min(tile_size);
            let dt = if py0 == 0 {
                unrot_dst_f.top
            } else if snap_edges {
                unrot_dst_f.top + (py0 as f32 * sy_scale).round()
            } else {
                unrot_dst_f.top + py0 as f32 * sy_scale
            };
            let db = if py0 + th == img_h {
                unrot_dst_f.bottom
            } else if snap_edges {
                unrot_dst_f.top + ((py0 + th) as f32 * sy_scale).round()
            } else {
                unrot_dst_f.top + (py0 + th) as f32 * sy_scale
            };
            for tx in tx0..=tx1 {
                let Some(entry) = slot.tiles.get(&(tx, ty)) else {
                    continue;
                };
                let px0 = tx * tile_size;
                let tw = (img_w - px0).min(tile_size);
                let dl = if px0 == 0 {
                    unrot_dst_f.left
                } else if snap_edges {
                    unrot_dst_f.left + (px0 as f32 * sx_scale).round()
                } else {
                    unrot_dst_f.left + px0 as f32 * sx_scale
                };
                let dr = if px0 + tw == img_w {
                    unrot_dst_f.right
                } else if snap_edges {
                    unrot_dst_f.left + ((px0 + tw) as f32 * sx_scale).round()
                } else {
                    unrot_dst_f.left + (px0 + tw) as f32 * sx_scale
                };
                let tile_dst = D2dRectF {
                    left: dl,
                    top: dt,
                    right: dr,
                    bottom: db,
                };
                if checker_ready && entry.bmp.has_alpha {
                    if let Some(ref brush) = self.checker_brush {
                        target.fill_rectangle(&tile_dst, brush.as_ptr());
                    }
                }
                target.draw_bitmap(&entry.bmp, &tile_dst, 1.0, interp_mode);
            }
        }

        if rq != 0 {
            let id = D2dMatrix3x2F::identity();
            target.set_transform(&id);
        }
    }

    #[inline]
    pub(super) unsafe fn draw_rect_1px(&self, rect: RECT, color: COLORREF, alpha: f32) {
        if let (Some(ref target), Some(ref brush)) = (&self.target, &self.solid_brush) {
            brush.set_color(colorref_to_d2d(color, alpha));
            // Align stroke center to half-pixel coordinates for crisp 1-pixel borders.
            let rf = D2dRectF {
                left: rect.left as f32 + 0.5,
                top: rect.top as f32 + 0.5,
                right: rect.right as f32 - 0.5,
                bottom: rect.bottom as f32 - 0.5,
            };
            target.draw_rectangle(&rf, brush.as_ptr(), 1.0);
        }
    }

    #[inline]
    pub(super) unsafe fn fill_rect(&self, rect: RECT, color: COLORREF, alpha: f32) {
        if let (Some(ref target), Some(ref brush)) = (&self.target, &self.solid_brush) {
            brush.set_color(colorref_to_d2d(color, alpha));
            let rf = D2dRectF::from_rect(rect);
            target.fill_rectangle(&rf, brush.as_ptr());
        }
    }

    #[inline]
    pub(super) unsafe fn fill_rounded_rect_f(
        &self,
        rect: D2dRectF,
        radius: f32,
        color: D2dColorF,
    ) {
        if let (Some(ref target), Some(ref brush)) = (&self.target, &self.solid_brush) {
            brush.set_color(color);
            let rr = D2dRoundedRect {
                rect,
                radius_x: radius,
                radius_y: radius,
            };
            target.fill_rounded_rectangle(&rr, brush.as_ptr());
        }
    }

    #[inline]
    pub(super) unsafe fn draw_rounded_rect_f(
        &self,
        rect: D2dRectF,
        radius: f32,
        color: D2dColorF,
        stroke_w: f32,
    ) {
        if let (Some(ref target), Some(ref brush)) = (&self.target, &self.solid_brush) {
            brush.set_color(color);
            let rr = D2dRoundedRect {
                rect,
                radius_x: radius,
                radius_y: radius,
            };
            target.draw_rounded_rectangle(&rr, brush.as_ptr(), stroke_w);
        }
    }

    #[inline]
    pub(super) unsafe fn fill_ellipse(&self, cx: f32, cy: f32, rx: f32, ry: f32, color: COLORREF) {
        if let (Some(ref target), Some(ref brush)) = (&self.target, &self.solid_brush) {
            brush.set_color(colorref_to_d2d(color, 1.0));
            let el = D2dEllipse {
                point: D2dPoint2F { x: cx, y: cy },
                radius_x: rx,
                radius_y: ry,
            };
            target.fill_ellipse(&el, brush.as_ptr());
        }
    }

    #[inline]
    pub(super) unsafe fn draw_ellipse(
        &self,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        color: COLORREF,
        stroke_w: f32,
    ) {
        if let (Some(ref target), Some(ref brush)) = (&self.target, &self.solid_brush) {
            brush.set_color(colorref_to_d2d(color, 1.0));
            let el = D2dEllipse {
                point: D2dPoint2F { x: cx, y: cy },
                radius_x: rx,
                radius_y: ry,
            };
            target.draw_ellipse(&el, brush.as_ptr(), stroke_w);
        }
    }

    #[inline]
    pub(super) unsafe fn draw_line_f(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        color: COLORREF,
        stroke_w: f32,
    ) {
        if let (Some(ref target), Some(ref brush)) = (&self.target, &self.solid_brush) {
            brush.set_color(colorref_to_d2d(color, 1.0));
            target.draw_line(
                D2dPoint2F { x: x0, y: y0 },
                D2dPoint2F { x: x1, y: y1 },
                brush.as_ptr(),
                stroke_w,
            );
        }
    }

    #[inline]
    pub(super) unsafe fn draw_strip_bitmap(
        &self,
        bmp: &D2dBitmap,
        dst_rect: RECT,
        opacity: f32,
    ) {
        if let Some(ref target) = self.target {
            let rf = D2dRectF::from_rect(dst_rect);
            target.draw_bitmap(bmp, &rf, opacity, D2D1_INTERP_NEAREST);
        }
    }
}

#[inline(always)]
pub(crate) const fn pack_colorref_bgra(c: COLORREF) -> u32 {
    let v = c.0;
    0xFF00_0000 | ((v & 0xFF) << 16) | (v & 0xFF00) | ((v >> 16) & 0xFF)
}
