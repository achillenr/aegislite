use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D_SIZE_U, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_ROUNDED_RECT, D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget,
    ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory,
    IDWriteTextFormat,
};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows::core::{HSTRING, PCWSTR, w};

pub struct D2dResources {
    pub d2d_factory: ID2D1Factory,
    pub dwrite_factory: IDWriteFactory,
    pub font_regular: IDWriteTextFormat,
    pub font_bold: IDWriteTextFormat,
    pub font_small: IDWriteTextFormat,
    pub font_title: IDWriteTextFormat,
}

impl D2dResources {
    pub fn new() -> windows_core::Result<Self> {
        Self::new_for_dpi(96)
    }

    pub fn new_for_dpi(dpi: u32) -> windows_core::Result<Self> {
        let s = dpi.max(96) as f32 / 96.0;
        // SAFETY: Initializing single-threaded Direct2D factory on UI thread.
        let d2d_factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        // SAFETY: Initializing shared DirectWrite factory.
        let dwrite_factory: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };

        let font_regular = make_format(&dwrite_factory, 13.0 * s, false, false)?;
        let font_bold = make_format(&dwrite_factory, 13.0 * s, true, false)?;
        let font_small = make_format(&dwrite_factory, 11.5 * s, false, false)?;
        let font_title = make_format(&dwrite_factory, 22.0 * s, true, true)?;

        Ok(Self {
            d2d_factory,
            dwrite_factory,
            font_regular,
            font_bold,
            font_small,
            font_title,
        })
    }
}

fn make_format(
    dw: &IDWriteFactory,
    size: f32,
    bold: bool,
    wrap: bool,
) -> windows_core::Result<IDWriteTextFormat> {
    let weight = if bold {
        DWRITE_FONT_WEIGHT_SEMI_BOLD
    } else {
        DWRITE_FONT_WEIGHT_NORMAL
    };
    // SAFETY: Creating DirectWrite text format for Segoe UI.
    let fmt = unsafe {
        dw.CreateTextFormat(
            w!("Segoe UI"),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("fr-FR"),
        )?
    };
    // SAFETY: Configuring paragraph alignment & wrapping on valid IDWriteTextFormat.
    unsafe {
        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = fmt.SetWordWrapping(if wrap {
            DWRITE_WORD_WRAPPING_WRAP
        } else {
            DWRITE_WORD_WRAPPING_NO_WRAP
        });
    }
    Ok(fmt)
}

pub struct WindowRenderTarget {
    hwnd: HWND,
    target: Option<ID2D1HwndRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
}

impl WindowRenderTarget {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            target: None,
            brush: None,
        }
    }

    pub fn ensure(
        &mut self,
        res: &D2dResources,
    ) -> windows_core::Result<(&ID2D1HwndRenderTarget, &ID2D1SolidColorBrush)> {
        if self.target.is_none() {
            let mut rc = RECT::default();
            // SAFETY: Valid hwnd and RECT pointer.
            unsafe { GetClientRect(self.hwnd, &raw mut rc)? };
            let width = (rc.right - rc.left).max(1) as u32;
            let height = (rc.bottom - rc.top).max(1) as u32;

            let rt_props = D2D1_RENDER_TARGET_PROPERTIES::default();
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: self.hwnd,
                pixelSize: D2D_SIZE_U { width, height },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };

            // SAFETY: Creating HWND render target bound to valid `self.hwnd`.
            let rt = unsafe {
                res.d2d_factory
                    .CreateHwndRenderTarget(&rt_props, &hwnd_props)?
            };
            // SAFETY: Default DPI scaling 1:1 with physical pixels for exact Win32 alignment.
            unsafe { rt.SetDpi(96.0, 96.0) };
            // SAFETY: Creating reusable solid color brush.
            let brush = unsafe { rt.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)? };
            self.target = Some(rt);
            self.brush = Some(brush);
        }

        let rt = self
            .target
            .as_ref()
            .ok_or_else(|| windows_core::Error::from_hresult(windows_core::HRESULT(-1)))?;
        let br = self
            .brush
            .as_ref()
            .ok_or_else(|| windows_core::Error::from_hresult(windows_core::HRESULT(-1)))?;
        Ok((rt, br))
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if let Some(rt) = &self.target {
            let size = D2D_SIZE_U {
                width: width.max(1),
                height: height.max(1),
            };
            // SAFETY: Resizing valid Direct2D render target.
            if unsafe { rt.Resize(&size) }.is_err() {
                self.invalidate_target();
            }
        }
    }

    pub fn invalidate_target(&mut self) {
        self.brush = None;
        self.target = None;
    }
}

pub fn rect_f(l: f32, t: f32, r: f32, b: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: l,
        top: t,
        right: r,
        bottom: b,
    }
}

pub fn fill_rect(
    rt: &ID2D1HwndRenderTarget,
    brush: &ID2D1SolidColorBrush,
    rc: D2D_RECT_F,
    color: D2D1_COLOR_F,
) {
    // SAFETY: Setting color and drawing filled rectangle on active Direct2D draw pass.
    unsafe {
        brush.SetColor(&color);
        rt.FillRectangle(&rc, brush);
    }
}

pub fn fill_round_rect(
    rt: &ID2D1HwndRenderTarget,
    brush: &ID2D1SolidColorBrush,
    rc: D2D_RECT_F,
    radius: f32,
    color: D2D1_COLOR_F,
) {
    let rr = D2D1_ROUNDED_RECT {
        rect: rc,
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: Valid render target, brush, and rounded rect.
    unsafe {
        brush.SetColor(&color);
        rt.FillRoundedRectangle(&rr, brush);
    }
}

pub fn stroke_round_rect(
    rt: &ID2D1HwndRenderTarget,
    brush: &ID2D1SolidColorBrush,
    rc: D2D_RECT_F,
    radius: f32,
    width: f32,
    color: D2D1_COLOR_F,
) {
    let rr = D2D1_ROUNDED_RECT {
        rect: rc,
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: Valid render target, brush, and rounded rect.
    unsafe {
        brush.SetColor(&color);
        rt.DrawRoundedRectangle(&rr, brush, width, None);
    }
}

pub fn draw_h_line(
    rt: &ID2D1HwndRenderTarget,
    brush: &ID2D1SolidColorBrush,
    x1: f32,
    y: f32,
    x2: f32,
    thickness: f32,
    color: D2D1_COLOR_F,
) {
    fill_rect(rt, brush, rect_f(x1, y, x2, y + thickness), color);
}

#[derive(Clone, Copy)]
pub enum AlignH {
    Left,
    Center,
    Right,
}

#[allow(clippy::too_many_arguments)]
pub fn draw_text(
    rt: &ID2D1HwndRenderTarget,
    brush: &ID2D1SolidColorBrush,
    fmt: &IDWriteTextFormat,
    text: &str,
    rc: D2D_RECT_F,
    color: D2D1_COLOR_F,
    align: AlignH,
    v_center: bool,
) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    if wide.is_empty() {
        return;
    }
    let h_align = match align {
        AlignH::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
        AlignH::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
        AlignH::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
    };
    let v_align = if v_center {
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER
    } else {
        DWRITE_PARAGRAPH_ALIGNMENT_NEAR
    };
    // SAFETY: Setting layout properties and drawing UTF-16 slice within active Direct2D pass.
    unsafe {
        let _ = fmt.SetTextAlignment(h_align);
        let _ = fmt.SetParagraphAlignment(v_align);
        brush.SetColor(&color);
        rt.DrawText(
            &wide,
            fmt,
            &rc,
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}

pub fn hstring(s: &str) -> HSTRING {
    HSTRING::from(s)
}

pub fn pcwstr(h: &HSTRING) -> PCWSTR {
    PCWSTR::from_raw(h.as_ptr())
}
