//! The renderer's own subtitles drawn above mpv's picture.
//!
//! mpv paints video and its bundled libass subtitles on the GPU, which is the
//! only way to keep a high frame rate. With a CSRI renderer (VSFilter,
//! VSFilterMod) the host's subtitles are a different rendition, so playback
//! would show the wrong ones. This module owns a second native window, stacked
//! above mpv's, that draws the host's subtitle bitmap at the video's position:
//!
//! * macOS: a borderless, transparent `NSWindow` attached as a child of the
//!   GPUI window, above mpv's child window. Its content view keeps one
//!   `CALayer` whose `contents` is the bitmap as a `CGImage`.
//! * Windows: an owned popup `HWND` with `WS_EX_LAYERED`, painted with
//!   `UpdateLayeredWindow` from a top-down DIB section.
//!
//! Both native placement and GPUI composition use the same cropped CSRI image.
//! The host sends premultiplied RGBA in source video pixels. Each compositor
//! maps that crop into the transformed picture and clips it to the preview.

#![cfg(any(target_os = "macos", target_os = "windows"))]

use anyhow::Result;
use gpui_kit::{Bounds, Pixels, Window};
use std::sync::Arc;

/// Subtitles cut out of one video frame, in video pixels.
#[derive(Debug, Clone, Default)]
pub struct Image {
    /// Size of the source video frame, before applying the display aspect ratio.
    pub video_width: u32,
    pub video_height: u32,
    /// Where the bitmap sits in that frame.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Premultiplied RGBA8, `width * height * 4` bytes, top row first.
    pub rgba: Vec<u8>,
}

impl Image {
    pub fn bounds_in(&self, picture: Bounds<Pixels>) -> Bounds<Pixels> {
        let x = f32::from(picture.size.width) / self.video_width as f32;
        let y = f32::from(picture.size.height) / self.video_height as f32;
        Bounds {
            origin: picture.origin
                + gpui_kit::point(
                    gpui_kit::px(self.x as f32 * x),
                    gpui_kit::px(self.y as f32 * y),
                ),
            size: gpui_kit::size(
                gpui_kit::px(self.width as f32 * x),
                gpui_kit::px(self.height as f32 * y),
            ),
        }
    }

    pub fn texture(&self) -> Arc<gpui_kit::RenderImage> {
        // GPUI's sprite texture uses straight BGRA, unlike the native layers.
        let bgra = self
            .rgba
            .chunks_exact(4)
            .flat_map(|rgba| {
                let alpha = u16::from(rgba[3]);
                let straight = |channel: u8| {
                    if alpha == 0 {
                        0
                    } else {
                        ((u16::from(channel) * 255 + alpha / 2) / alpha).min(255) as u8
                    }
                };
                [
                    straight(rgba[2]),
                    straight(rgba[1]),
                    straight(rgba[0]),
                    rgba[3],
                ]
            })
            .collect();
        let image = image::RgbaImage::from_raw(self.width, self.height, bgra).unwrap();
        Arc::new(gpui_kit::RenderImage::new([image::Frame::new(image)]))
    }

    fn shared(left: Option<&Arc<Self>>, right: Option<&Arc<Self>>) -> bool {
        match (left, right) {
            (Some(left), Some(right)) => Arc::ptr_eq(left, right),
            (None, None) => true,
            _ => false,
        }
    }
}

pub struct SubtitleLayer {
    layer: platform::Layer,
}

impl SubtitleLayer {
    pub fn new(window: &Window) -> Result<Self> {
        Ok(Self {
            layer: platform::Layer::new(window)?,
        })
    }

    /// Paints the current crop above mpv, within the preview viewport.
    pub fn place(
        &mut self,
        viewport: Bounds<Pixels>,
        picture: Bounds<Pixels>,
        native: Option<usize>,
        image: Option<&Arc<Image>>,
    ) {
        #[cfg(target_os = "macos")]
        {
            let _ = native;
            self.layer.place(viewport, picture, image);
        }
        #[cfg(target_os = "windows")]
        if let Some(native) = native {
            self.layer.place(viewport, picture, native, image);
        }
    }

    /// Hides the layer while a workspace overlay covers the picture.
    pub fn hide(&mut self) {
        self.layer.hide();
    }
}

impl Drop for SubtitleLayer {
    fn drop(&mut self) {
        self.layer.detach();
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{Arc, Image};
    use anyhow::{Result, anyhow};
    use gpui_kit::{Bounds, Pixels, Window};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ffi::{CStr, c_char, c_void};
    use std::ptr;

    /// `NSWindowAbove` (NSWindowOrderingMode).
    const NS_WINDOW_ABOVE: isize = 1;
    /// `NSBackingStoreBuffered`.
    const NS_BACKING_BUFFERED: usize = 2;
    /// `kCGImageAlphaPremultipliedLast`: bytes are R, G, B, A.
    const ALPHA_PREMULTIPLIED_LAST: u32 = 1;

    #[repr(C)]
    #[derive(Clone, Copy, Default, PartialEq)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default, PartialEq)]
    struct CGSize {
        width: f64,
        height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default, PartialEq)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *const c_void;
        fn objc_msgSend();
        #[cfg(target_arch = "x86_64")]
        fn objc_msgSend_stret();
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
        fn CGColorSpaceRelease(space: *mut c_void);
        fn CGDataProviderCreateWithData(
            info: *mut c_void,
            data: *const c_void,
            size: usize,
            release: *const c_void,
        ) -> *mut c_void;
        fn CGDataProviderRelease(provider: *mut c_void);
        fn CGImageCreate(
            width: usize,
            height: usize,
            bits_per_component: usize,
            bits_per_pixel: usize,
            bytes_per_row: usize,
            space: *mut c_void,
            bitmap_info: u32,
            provider: *mut c_void,
            decode: *const f64,
            should_interpolate: bool,
            intent: u32,
        ) -> *mut c_void;
        fn CGImageRelease(image: *mut c_void);
    }

    type SelObj = unsafe extern "C" fn(*mut c_void, *const c_void) -> *mut c_void;
    type SelVoid = unsafe extern "C" fn(*mut c_void, *const c_void);
    type SelBool = unsafe extern "C" fn(*mut c_void, *const c_void, i8);
    type SelBoolGet = unsafe extern "C" fn(*mut c_void, *const c_void) -> i8;
    type SelObjArg = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void);
    type SelCStrArg =
        unsafe extern "C" fn(*mut c_void, *const c_void, *const c_char) -> *mut c_void;
    type SelChildWindow = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void, isize);
    type SelRectVoid = unsafe extern "C" fn(*mut c_void, *const c_void, CGRect);
    type SelRectBool = unsafe extern "C" fn(*mut c_void, *const c_void, CGRect, i8);
    type SelRectGet = unsafe extern "C" fn(*mut c_void, *const c_void) -> CGRect;
    /// `initWithContentRect:styleMask:backing:defer:`
    type SelWindowInit =
        unsafe extern "C" fn(*mut c_void, *const c_void, CGRect, usize, usize, i8) -> *mut c_void;
    /// A rect-in, rect-out message (`convertRect:toView:`, `convertRectToScreen:`).
    type SelRectCall =
        unsafe extern "C" fn(*mut c_void, *const c_void, CGRect, *mut c_void) -> CGRect;

    unsafe fn msg_send<F: Copy>() -> F {
        debug_assert_eq!(
            std::mem::size_of::<F>(),
            std::mem::size_of::<*const c_void>()
        );
        unsafe { std::mem::transmute_copy::<*const c_void, F>(&(objc_msgSend as *const c_void)) }
    }

    fn selector(name: &CStr) -> *const c_void {
        unsafe { sel_registerName(name.as_ptr()) }
    }

    unsafe fn cls(name: &CStr) -> *mut c_void {
        unsafe { objc_getClass(name.as_ptr()) }
    }

    unsafe fn view_bounds(view: *mut c_void) -> CGRect {
        #[cfg(target_arch = "x86_64")]
        {
            let mut rect = CGRect::default();
            let send: unsafe extern "C" fn(*mut CGRect, *mut c_void, *const c_void) =
                unsafe { std::mem::transmute(objc_msgSend_stret as *const c_void) };
            unsafe { send(&mut rect, view, selector(c"bounds")) };
            rect
        }
        #[cfg(not(target_arch = "x86_64"))]
        unsafe {
            msg_send::<SelRectGet>()(view, selector(c"bounds"))
        }
    }

    unsafe fn convert_rect(receiver: *mut c_void, sel: &CStr, rect: CGRect) -> CGRect {
        #[cfg(target_arch = "x86_64")]
        {
            let mut out = CGRect::default();
            let send: unsafe extern "C" fn(
                *mut c_void,
                *mut c_void,
                *const c_void,
                CGRect,
                *mut c_void,
            ) = unsafe { std::mem::transmute(objc_msgSend_stret as *const c_void) };
            unsafe { send(&mut out, receiver, selector(sel), rect, ptr::null_mut()) };
            out
        }
        #[cfg(not(target_arch = "x86_64"))]
        unsafe {
            msg_send::<SelRectCall>()(receiver, selector(sel), rect, ptr::null_mut())
        }
    }

    fn parent_ns_view(window: &Window) -> Result<*mut c_void> {
        let handle = HasWindowHandle::window_handle(window)
            .map_err(|error| anyhow!("no native window handle: {error}"))?;
        match handle.as_raw() {
            RawWindowHandle::AppKit(handle) => Ok(handle.ns_view.as_ptr()),
            _ => Err(anyhow!("window is not AppKit-backed")),
        }
    }

    /// The bitmap currently uploaded. `CGDataProviderCreateWithData` does not
    /// take ownership, so the pixels stay here until the image is released.
    struct Content {
        image: *mut c_void,
        /// Keeps the data provider's borrowed pixels alive.
        source: Arc<Image>,
        frame: Option<CGRect>,
    }

    pub struct Layer {
        parent: *mut c_void,
        parent_window: *mut c_void,
        window: *mut c_void,
        /// The one sublayer that carries the bitmap.
        layer: *mut c_void,
        content: Option<Content>,
        visible: bool,
        frame: Option<CGRect>,
    }

    impl Layer {
        pub fn new(window: &Window) -> Result<Self> {
            let parent = parent_ns_view(window)?;
            unsafe {
                let parent_window = msg_send::<SelObj>()(parent, selector(c"window"));
                if parent_window.is_null() {
                    return Err(anyhow!("window is not attached yet"));
                }
                let alloc = msg_send::<SelObj>()(cls(c"NSWindow"), selector(c"alloc"));
                let create = msg_send::<SelWindowInit>();
                let native = create(
                    alloc,
                    selector(c"initWithContentRect:styleMask:backing:defer:"),
                    CGRect {
                        origin: CGPoint { x: 0., y: 0. },
                        size: CGSize {
                            width: 1.,
                            height: 1.,
                        },
                    },
                    0,
                    NS_BACKING_BUFFERED,
                    0,
                );
                if native.is_null() {
                    return Err(anyhow!("could not create the subtitle window"));
                }
                msg_send::<SelBool>()(native, selector(c"setOpaque:"), 0);
                msg_send::<SelBool>()(native, selector(c"setIgnoresMouseEvents:"), 1);
                msg_send::<SelBool>()(native, selector(c"setHasShadow:"), 0);
                let clear = msg_send::<SelObj>()(cls(c"NSColor"), selector(c"clearColor"));
                msg_send::<SelObjArg>()(native, selector(c"setBackgroundColor:"), clear);

                let view = msg_send::<SelObj>()(native, selector(c"contentView"));
                msg_send::<SelBool>()(view, selector(c"setWantsLayer:"), 1);
                let root = msg_send::<SelObj>()(view, selector(c"layer"));
                msg_send::<SelBool>()(root, selector(c"setMasksToBounds:"), 1);
                let layer = msg_send::<SelObj>()(cls(c"CALayer"), selector(c"layer"));
                let gravity = msg_send::<SelCStrArg>()(
                    cls(c"NSString"),
                    selector(c"stringWithUTF8String:"),
                    c"resize".as_ptr(),
                );
                msg_send::<SelObjArg>()(layer, selector(c"setContentsGravity:"), gravity);
                msg_send::<SelObjArg>()(root, selector(c"addSublayer:"), layer);

                msg_send::<SelVoid>()(parent_window, selector(c"retain"));
                msg_send::<SelChildWindow>()(
                    parent_window,
                    selector(c"addChildWindow:ordered:"),
                    native,
                    NS_WINDOW_ABOVE,
                );
                msg_send::<SelObjArg>()(native, selector(c"orderOut:"), ptr::null_mut());
                msg_send::<SelVoid>()(parent_window, selector(c"makeKeyWindow"));
                Ok(Self {
                    parent,
                    parent_window,
                    window: native,
                    layer,
                    content: None,
                    visible: false,
                    frame: None,
                })
            }
        }

        pub fn place(
            &mut self,
            viewport: Bounds<Pixels>,
            picture: Bounds<Pixels>,
            image: Option<&Arc<Image>>,
        ) {
            if !Image::shared(self.content.as_ref().map(|content| &content.source), image) {
                self.set_image(image);
            }
            if self.content.is_none() {
                self.hide();
                return;
            }
            unsafe {
                let parent_bounds = view_bounds(self.parent);
                let flipped = msg_send::<SelBoolGet>()(self.parent, selector(c"isFlipped")) != 0;
                let x = f64::from(f32::from(viewport.origin.x));
                let y = f64::from(f32::from(viewport.origin.y));
                let width = f64::from(f32::from(viewport.size.width));
                let height = f64::from(f32::from(viewport.size.height));
                let y = if flipped {
                    y
                } else {
                    parent_bounds.size.height - y - height
                };
                let local = CGRect {
                    origin: CGPoint { x, y },
                    size: CGSize { width, height },
                };
                let in_window = convert_rect(self.parent, c"convertRect:toView:", local);
                let screen = convert_rect(self.parent_window, c"convertRectToScreen:", in_window);
                if self.frame != Some(screen) {
                    msg_send::<SelRectBool>()(
                        self.window,
                        selector(c"setFrame:display:"),
                        screen,
                        1,
                    );
                    self.frame = Some(screen);
                }
                self.layout(viewport, picture);
                // mpv raises its own window when it returns after an overlay.
                msg_send::<SelObjArg>()(self.window, selector(c"orderFront:"), ptr::null_mut());
                self.visible = true;
            }
        }

        pub fn hide(&mut self) {
            if self.visible {
                unsafe {
                    msg_send::<SelObjArg>()(self.window, selector(c"orderOut:"), ptr::null_mut());
                }
                self.visible = false;
            }
        }

        fn set_image(&mut self, image: Option<&Arc<Image>>) {
            self.drop_image();
            let Some(image) = image else { return };
            let pixels = &image.rgba;
            unsafe {
                let provider = CGDataProviderCreateWithData(
                    ptr::null_mut(),
                    pixels.as_ptr().cast(),
                    pixels.len(),
                    ptr::null(),
                );
                if provider.is_null() {
                    return;
                }
                let space = CGColorSpaceCreateDeviceRGB();
                let cg = CGImageCreate(
                    image.width as usize,
                    image.height as usize,
                    8,
                    32,
                    image.width as usize * 4,
                    space,
                    ALPHA_PREMULTIPLIED_LAST,
                    provider,
                    ptr::null(),
                    true,
                    0,
                );
                CGColorSpaceRelease(space);
                CGDataProviderRelease(provider);
                if cg.is_null() {
                    return;
                }
                // No implicit animation: a new bitmap has to appear at once,
                // and Core Animation would otherwise cross-fade it. The layer
                // keeps its own reference to the image; this one stays with
                // `Content` so `drop_image` releases it exactly once.
                msg_send::<SelVoid>()(cls(c"CATransaction"), selector(c"begin"));
                msg_send::<SelBool>()(cls(c"CATransaction"), selector(c"setDisableActions:"), 1);
                msg_send::<SelObjArg>()(self.layer, selector(c"setContents:"), cg);
                msg_send::<SelVoid>()(cls(c"CATransaction"), selector(c"commit"));
                self.content = Some(Content {
                    image: cg,
                    source: image.clone(),
                    frame: None,
                });
            }
        }

        fn layout(&mut self, viewport: Bounds<Pixels>, picture: Bounds<Pixels>) {
            let Some(content) = &mut self.content else {
                return;
            };
            let crop = content.source.bounds_in(picture);
            let frame = CGRect {
                origin: CGPoint {
                    x: f64::from(f32::from(crop.origin.x - viewport.origin.x)),
                    y: f64::from(f32::from(
                        viewport.origin.y + viewport.size.height - crop.origin.y - crop.size.height,
                    )),
                },
                size: CGSize {
                    width: f64::from(f32::from(crop.size.width)),
                    height: f64::from(f32::from(crop.size.height)),
                },
            };
            if content.frame == Some(frame) {
                return;
            }
            content.frame = Some(frame);
            unsafe {
                msg_send::<SelVoid>()(cls(c"CATransaction"), selector(c"begin"));
                msg_send::<SelBool>()(cls(c"CATransaction"), selector(c"setDisableActions:"), 1);
                msg_send::<SelRectVoid>()(self.layer, selector(c"setFrame:"), frame);
                msg_send::<SelVoid>()(cls(c"CATransaction"), selector(c"commit"));
            }
        }

        fn drop_image(&mut self) {
            if let Some(content) = self.content.take() {
                unsafe {
                    // The layer's reference goes first; `Content` owns the other.
                    msg_send::<SelObjArg>()(self.layer, selector(c"setContents:"), ptr::null_mut());
                    CGImageRelease(content.image);
                }
            }
        }

        pub fn detach(&mut self) {
            self.drop_image();
            unsafe {
                msg_send::<SelObjArg>()(
                    self.parent_window,
                    selector(c"removeChildWindow:"),
                    self.window,
                );
                msg_send::<SelObjArg>()(self.window, selector(c"orderOut:"), ptr::null_mut());
                msg_send::<SelVoid>()(self.window, selector(c"close"));
                msg_send::<SelVoid>()(self.parent_window, selector(c"release"));
            }
            self.window = ptr::null_mut();
            self.layer = ptr::null_mut();
        }
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::{Arc, Bounds, Image, Pixels};
    use anyhow::{Result, anyhow};
    use gpui_kit::Window;
    use image::{ImageBuffer, Rgba, imageops};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::LazyLock;

    type Hwnd = *mut c_void;
    type WndProc = unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize;

    const WS_POPUP: u32 = 0x8000_0000;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_LAYERED: u32 = 0x0008_0000;
    const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_SHOWWINDOW: u32 = 0x0040;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const GW_HWNDPREV: u32 = 0x0003;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SW_HIDE: i32 = 0;
    const WM_NCHITTEST: u32 = 0x0084;
    const HTTRANSPARENT: isize = -1;
    const ULW_ALPHA: u32 = 0x0000_0002;
    const AC_SRC_OVER: u8 = 0x00;
    const AC_SRC_ALPHA: u8 = 0x01;
    const DIB_RGB_COLORS: u32 = 0;
    const BI_RGB: u32 = 0;

    #[repr(C)]
    struct WndClassW {
        style: u32,
        wnd_proc: Option<WndProc>,
        cls_extra: i32,
        wnd_extra: i32,
        instance: *mut c_void,
        icon: *mut c_void,
        cursor: *mut c_void,
        background: *mut c_void,
        menu_name: *const u16,
        class_name: *const u16,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Default, PartialEq, Eq)]
    struct Size {
        width: i32,
        height: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct BitmapInfoHeader {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        x_pels_per_meter: i32,
        y_pels_per_meter: i32,
        clr_used: u32,
        clr_important: u32,
    }

    #[repr(C)]
    struct BitmapInfo {
        header: BitmapInfoHeader,
        colours: [u32; 1],
    }

    #[repr(C)]
    struct BlendFunction {
        blend_op: u8,
        blend_flags: u8,
        source_constant_alpha: u8,
        alpha_format: u8,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClassW(class: *const WndClassW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: Hwnd,
            menu: *mut c_void,
            instance: *mut c_void,
            param: *const c_void,
        ) -> Hwnd;
        fn DefWindowProcW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn DestroyWindow(hwnd: Hwnd) -> i32;
        fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
        fn SetWindowPos(
            hwnd: Hwnd,
            insert_after: Hwnd,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn GetWindow(hwnd: Hwnd, command: u32) -> Hwnd;
        fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
        fn UpdateLayeredWindow(
            hwnd: Hwnd,
            dst: *mut c_void,
            dst_point: *const Point,
            size: *const Size,
            src: *mut c_void,
            src_point: *const Point,
            colour: u32,
            blend: *const BlendFunction,
            flags: u32,
        ) -> i32;
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateCompatibleDC(dc: *mut c_void) -> *mut c_void;
        fn DeleteDC(dc: *mut c_void) -> i32;
        fn CreateDIBSection(
            dc: *mut c_void,
            info: *const BitmapInfo,
            usage: u32,
            bits: *mut *mut c_void,
            section: *mut c_void,
            offset: u32,
        ) -> *mut c_void;
        fn SelectObject(dc: *mut c_void, object: *mut c_void) -> *mut c_void;
        fn DeleteObject(object: *mut c_void) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn class_name() -> &'static [u16] {
        static NAME: LazyLock<Vec<u16>> = LazyLock::new(|| wide("AegisubSubtitleLayer"));
        &NAME
    }

    unsafe extern "system" fn layer_proc(
        hwnd: Hwnd,
        message: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize {
        if message == WM_NCHITTEST {
            return HTTRANSPARENT;
        }
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    fn register_class() -> std::result::Result<(), String> {
        let class = WndClassW {
            style: 0,
            wnd_proc: Some(layer_proc),
            cls_extra: 0,
            wnd_extra: 0,
            instance: unsafe { GetModuleHandleW(ptr::null()) },
            icon: ptr::null_mut(),
            cursor: ptr::null_mut(),
            background: ptr::null_mut(),
            menu_name: ptr::null(),
            class_name: class_name().as_ptr(),
        };
        if unsafe { RegisterClassW(&class) } != 0 {
            return Ok(());
        }
        // The class outlives every layer this process makes: a second one is
        // registered already, and that is fine.
        match std::io::Error::last_os_error().raw_os_error() {
            Some(1410) => Ok(()),
            _ => Err(format!(
                "RegisterClassW failed: {}",
                std::io::Error::last_os_error()
            )),
        }
    }

    pub struct Layer {
        window: Hwnd,
        mem_dc: *mut c_void,
        dib: *mut c_void,
        old_bitmap: *mut c_void,
        dib_size: Size,
        bits: *mut u8,
        picture: Hwnd,
        placement: Option<(Rect, Rect)>,
        image: Option<Arc<Image>>,
        painted: bool,
        shown: bool,
    }

    impl Layer {
        pub fn new(window: &Window) -> Result<Self> {
            let handle = HasWindowHandle::window_handle(window)
                .map_err(|error| anyhow!("no native window handle: {error}"))?;
            let parent = match handle.as_raw() {
                RawWindowHandle::Win32(handle) => handle.hwnd.get() as Hwnd,
                _ => return Err(anyhow!("window is not Win32-backed")),
            };
            register_class().map_err(|error| anyhow!(error))?;
            let native = unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                    class_name().as_ptr(),
                    ptr::null(),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    parent,
                    ptr::null_mut(),
                    GetModuleHandleW(ptr::null()),
                    ptr::null(),
                )
            };
            if native.is_null() {
                return Err(anyhow!(
                    "CreateWindowExW failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            let mem_dc = unsafe { CreateCompatibleDC(ptr::null_mut()) };
            if mem_dc.is_null() {
                unsafe { DestroyWindow(native) };
                return Err(anyhow!("CreateCompatibleDC failed"));
            }
            Ok(Self {
                window: native,
                mem_dc,
                dib: ptr::null_mut(),
                old_bitmap: ptr::null_mut(),
                dib_size: Size::default(),
                bits: ptr::null_mut(),
                picture: ptr::null_mut(),
                placement: None,
                image: None,
                painted: false,
                shown: false,
            })
        }

        pub fn place(
            &mut self,
            viewport: Bounds<Pixels>,
            picture: Bounds<Pixels>,
            native: usize,
            image: Option<&Arc<Image>>,
        ) {
            self.picture = native as Hwnd;
            let mut clip = Rect::default();
            if unsafe { GetWindowRect(self.picture, &mut clip) } == 0
                || clip.left >= clip.right
                || clip.top >= clip.bottom
            {
                self.hide();
                return;
            }
            // Win32 reports physical pixels after mpv's popup has been rounded.
            let sx = (clip.right - clip.left) as f32 / f32::from(viewport.size.width);
            let sy = (clip.bottom - clip.top) as f32 / f32::from(viewport.size.height);
            let desired = image.map(|image| {
                let crop = image.bounds_in(picture);
                let x = f32::from(crop.origin.x - viewport.origin.x) * sx;
                let y = f32::from(crop.origin.y - viewport.origin.y) * sy;
                Rect {
                    left: clip.left + x.round() as i32,
                    top: clip.top + y.round() as i32,
                    right: clip.left + (x + f32::from(crop.size.width) * sx).round() as i32,
                    bottom: clip.top + (y + f32::from(crop.size.height) * sy).round() as i32,
                }
            });
            let placement = desired.map(|desired| (clip, desired));
            if self.placement != placement || !Image::shared(self.image.as_ref(), image) {
                self.placement = placement;
                self.image = image.cloned();
                self.paint();
            }
            self.show_if_painted();
        }

        fn paint(&mut self) {
            self.painted = false;
            let Some((clip, desired)) = self.placement else {
                return;
            };
            let dst = Point {
                x: clip.left.max(desired.left),
                y: clip.top.max(desired.top),
            };
            let size = Size {
                width: clip.right.min(desired.right) - dst.x,
                height: clip.bottom.min(desired.bottom) - dst.y,
            };
            if size.width <= 0 || size.height <= 0 {
                return;
            }
            if self.dib_size != size && !self.resize_dib(size.width, size.height) {
                return;
            }
            let image = self.image.as_ref().unwrap();
            let width = desired.right - desired.left;
            let height = desired.bottom - desired.top;
            let clipped = size.width != width || size.height != height;
            let source = ImageBuffer::<Rgba<u8>, _>::from_raw(
                image.width,
                image.height,
                image.rgba.as_slice(),
            )
            .unwrap();
            if clipped {
                // Sample only the visible crop, even when zoom makes the full
                // bitmap much larger than the screen.
                let x0 = dst.x - desired.left;
                let y0 = dst.y - desired.top;
                let sx = 1. / width as f32;
                let sy = 1. / height as f32;
                self.painted = self.upload(dst, size, |x, y| {
                    imageops::sample_bilinear(
                        &source,
                        (x0 as f32 + x as f32 + 0.5) * sx,
                        (y0 as f32 + y as f32 + 0.5) * sy,
                    )
                    .unwrap()
                    .0
                });
            } else if image.width == width as u32 && image.height == height as u32 {
                self.painted = self.upload(dst, size, |x, y| source.get_pixel(x, y).0);
            } else {
                let scaled = imageops::resize(
                    &source,
                    width as u32,
                    height as u32,
                    imageops::FilterType::Triangle,
                );
                self.painted = self.upload(dst, size, |x, y| scaled.get_pixel(x, y).0);
            }
        }

        fn upload(&self, dst: Point, size: Size, sample: impl Fn(u32, u32) -> [u8; 4]) -> bool {
            let row = size.width as usize * 4;
            let bytes = row * size.height as usize;
            unsafe {
                let dib = std::slice::from_raw_parts_mut(self.bits, bytes);
                for (y, scanline) in dib.chunks_exact_mut(row).enumerate() {
                    for (x, bgra) in scanline.chunks_exact_mut(4).enumerate() {
                        let [r, g, b, a] = sample(x as u32, y as u32);
                        bgra.copy_from_slice(&[b, g, r, a]);
                    }
                }
                let blend = BlendFunction {
                    blend_op: AC_SRC_OVER,
                    blend_flags: 0,
                    source_constant_alpha: 255,
                    alpha_format: AC_SRC_ALPHA,
                };
                UpdateLayeredWindow(
                    self.window,
                    ptr::null_mut(),
                    &dst,
                    &size,
                    self.mem_dc,
                    &Point::default(),
                    0,
                    &blend,
                    ULW_ALPHA,
                ) != 0
            }
        }

        pub fn hide(&mut self) {
            if self.shown {
                unsafe { ShowWindow(self.window, SW_HIDE) };
                self.shown = false;
            }
        }

        fn show_if_painted(&mut self) {
            if !self.painted {
                self.hide();
                return;
            }
            // Insert the subtitle popup immediately above the mpv popup.
            unsafe {
                let above = GetWindow(self.picture, GW_HWNDPREV);
                if above == self.window && self.shown {
                    return;
                }
                let flags = if above == self.window {
                    SWP_NOZORDER
                } else {
                    0
                };
                self.shown = SetWindowPos(
                    self.window,
                    above,
                    0,
                    0,
                    0,
                    0,
                    flags | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                ) != 0;
            }
        }

        fn resize_dib(&mut self, width: i32, height: i32) -> bool {
            let info = BitmapInfo {
                // Negative height: top-down rows, the order the host sends.
                header: BitmapInfoHeader {
                    size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                    width,
                    height: -height,
                    planes: 1,
                    bit_count: 32,
                    compression: BI_RGB,
                    size_image: 0,
                    x_pels_per_meter: 0,
                    y_pels_per_meter: 0,
                    clr_used: 0,
                    clr_important: 0,
                },
                colours: [0],
            };
            let mut bits = ptr::null_mut();
            let dib = unsafe {
                CreateDIBSection(
                    self.mem_dc,
                    &info,
                    DIB_RGB_COLORS,
                    &mut bits,
                    ptr::null_mut(),
                    0,
                )
            };
            if dib.is_null() {
                return false;
            }
            unsafe {
                let previous = SelectObject(self.mem_dc, dib);
                if self.dib.is_null() {
                    self.old_bitmap = previous;
                } else {
                    DeleteObject(self.dib);
                }
            }
            self.dib = dib;
            self.dib_size = Size { width, height };
            self.bits = bits.cast();
            true
        }

        pub fn detach(&mut self) {
            unsafe {
                ShowWindow(self.window, SW_HIDE);
                if !self.dib.is_null() {
                    SelectObject(self.mem_dc, self.old_bitmap);
                    DeleteObject(self.dib);
                    self.dib = ptr::null_mut();
                }
                if !self.mem_dc.is_null() {
                    DeleteDC(self.mem_dc);
                    self.mem_dc = ptr::null_mut();
                }
                if !self.window.is_null() {
                    DestroyWindow(self.window);
                    self.window = ptr::null_mut();
                }
            }
        }
    }
}
