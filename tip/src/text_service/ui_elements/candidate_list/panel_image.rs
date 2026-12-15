// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    cell::{Cell, RefCell},
    collections::{HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
    time::SystemTime,
};

use anyhow::{Context, Result, ensure};
use chewing_tip_core::shell::user_dir;
use log::error;
use taffy::{
    Position,
    geometry::{Rect, Size},
    prelude::{Style, auto, length},
    tree::NodeId,
};
use windows::Win32::{
    Foundation::{GENERIC_READ, HWND},
    Graphics::{
        Direct2D::{
            Common::{D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT},
            D2D1_BITMAP_PROPERTIES1, ID2D1BitmapBrush1, ID2D1DeviceContext,
        },
        DirectWrite::IDWriteFactory1,
        Dwm::{
            DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
            DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT, DWMWCP_ROUND, DWMWINDOWATTRIBUTE,
            DwmSetWindowAttribute,
        },
        Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        Imaging::{
            CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
            WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
            WICDecodeMetadataCacheOnDemand,
        },
    },
    System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
};
use windows_core::HSTRING;
use windows_numerics::Matrix3x2;

use super::{
    Columns, FrameGeometry, HIGHLIGHT_PAD_X, HIGHLIGHT_PAD_Y, MARGIN, Model, Panel, Scene,
    TextMeasurer, TextStyle, UiTree, render,
};

const IDLE: u8 = 10;
const LABEL_GAP: f32 = 3.0;
const FADE: f32 = 0.15;

fn panel_image_index(
    selecting: bool,
    use_cursor: bool,
    current_sel: usize,
    item_count: usize,
) -> u8 {
    if selecting && use_cursor && current_sel < item_count.min(9) {
        current_sel as u8 + 1
    } else {
        IDLE
    }
}

fn image_dir(configured: &str) -> Result<PathBuf> {
    if configured.is_empty() {
        Ok(user_dir()?.join("panel"))
    } else {
        Ok(PathBuf::from(configured))
    }
}

struct Layout {
    row: f32,
    left: f32,
    label: f32,
    height: f32,
    image_width: f32,
}

impl Layout {
    fn new(font: f32, line_height: f32, label: f32, four_chars: f32, widest: f32) -> Self {
        let row = line_height.max(font * 1.6);
        let height = 10.8 * row;
        Self {
            row,
            left: 2.0 * MARGIN + label + LABEL_GAP + four_chars.max(widest),
            label,
            height,
            image_width: height * 2.0 / 3.0,
        }
    }

    fn center(&self, index: usize) -> f32 {
        (index + 1) as f32 * self.row
    }

    fn pixels(&self, dpi: f32) -> (u32, u32) {
        let scale = dpi / 96.0;
        (
            (self.image_width * scale).round() as u32,
            (self.height * scale).round() as u32,
        )
    }
}

// Only scaled, premultiplied CPU pixels may be shared between TSF threads.
struct Bitmap {
    path: PathBuf,
    size: (u32, u32),
    modified: Option<SystemTime>,
    pixels: Vec<u8>,
}

static CACHE: Mutex<VecDeque<Arc<Bitmap>>> = Mutex::new(VecDeque::new());
static REPORTED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

fn report_once(path: &Path, err: &anyhow::Error) {
    let first = REPORTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path.to_owned());
    if first {
        error!("Failed to load candidate image {}: {err:#}", path.display());
    }
}

fn cached_bitmap(path: &Path, size: (u32, u32)) -> Result<Arc<Bitmap>> {
    // Check for replacement/removal even when a previous composition used this image.
    let modified = path.metadata()?.modified().ok();
    let matches = |b: &Arc<Bitmap>| b.path == path && b.size == size;
    {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(bitmap) = cache.iter().find(|b| matches(b) && b.modified == modified) {
            return Ok(bitmap.clone());
        }
        cache.retain(|b| !matches(b));
    }
    // Do not hold a process-wide lock while calling WIC or doing file I/O.
    let pixels = decode(path, size)?;
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(bitmap) = cache.iter().find(|b| matches(b) && b.modified == modified) {
        return Ok(bitmap.clone());
    }
    let bitmap = Arc::new(Bitmap {
        path: path.to_owned(),
        size,
        modified,
        pixels,
    });
    cache.retain(|b| !matches(b));
    if cache.len() == 10 {
        cache.pop_front();
    }
    cache.push_back(bitmap.clone());
    Ok(bitmap)
}

fn decode(path: &Path, (width, height): (u32, u32)) -> Result<Vec<u8>> {
    ensure!(width > 0 && height > 0, "empty panel image");
    let stride = width.checked_mul(4).context("image stride overflow")?;
    let bytes = stride.checked_mul(height).context("image size overflow")? as usize;
    let mut pixels = Vec::new();
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let decoder = factory.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(&frame, width, height, WICBitmapInterpolationModeFant)?;
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &scaler,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        pixels.try_reserve_exact(bytes)?;
        pixels.resize(bytes, 0);
        converter.CopyPixels(std::ptr::null(), stride, &mut pixels)?;
    }
    // Fade all four premultiplied channels. The clamped first column is transparent
    // so the bitmap brush leaves the entire text column untouched.
    let fade = fade_width(width as f32);
    for row in pixels.chunks_exact_mut(stride as usize) {
        for (x, pixel) in row
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .take(fade.ceil() as usize)
            .enumerate()
        {
            let alpha = x as f32 / fade;
            for channel in pixel {
                *channel = (*channel as f32 * alpha).round() as u8;
            }
        }
    }
    Ok(pixels)
}

fn fade_width(width: f32) -> f32 {
    width * FADE
}

fn dwm(hwnd: HWND, attribute: DWMWINDOWATTRIBUTE, value: i32) -> windows_core::Result<()> {
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attribute,
            std::ptr::from_ref(&value).cast(),
            size_of::<i32>() as u32,
        )
    }
}

#[derive(Default)]
pub(super) struct Images {
    // A D2D resource belongs to just this window, never to the process cache.
    brush: RefCell<Option<(Weak<Bitmap>, ID2D1BitmapBrush1)>>,
    acrylic: Cell<Option<bool>>,
}

impl Images {
    fn brush(
        &self,
        target: &ID2D1DeviceContext,
        bitmap: &Arc<Bitmap>,
    ) -> Result<ID2D1BitmapBrush1> {
        let key = Arc::downgrade(bitmap);
        if let Some((cached, brush)) = &*self.brush.borrow()
            && cached.ptr_eq(&key)
        {
            return Ok(brush.clone());
        }
        let (width, height) = bitmap.size;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let brush = unsafe {
            let image = target.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(bitmap.pixels.as_ptr().cast()),
                width * 4,
                &props,
            )?;
            target.CreateBitmapBrush(&image, None, None)?
        };
        self.brush.replace(Some((key, brush.clone())));
        Ok(brush)
    }

    pub(super) fn disable_acrylic(&self, hwnd: HWND) {
        if self.acrylic.take() == Some(true) {
            for (attr, value) in [
                (DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_NONE.0),
                (DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT.0),
            ] {
                if let Err(err) = dwm(hwnd, attr, value) {
                    error!("Failed to reset candidate backdrop: {err}");
                }
            }
        }
    }

    fn enable_acrylic(&self, hwnd: HWND) -> bool {
        if let Some(active) = self.acrylic.get() {
            return active;
        }
        self.acrylic.set(Some(false));
        let result = dwm(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0)
            .and_then(|()| dwm(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_TRANSIENTWINDOW.0));
        if let Err(err) = result {
            let _ = dwm(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT.0);
            error!("Failed to enable candidate backdrop: {err}");
            return false;
        }
        self.acrylic.set(Some(true));
        true
    }

    fn image_panel(
        &self,
        model: &Model,
        layout: &Layout,
        target: &ID2D1DeviceContext,
        hwnd: HWND,
        dpi: f32,
    ) -> Option<Panel> {
        let dir = match image_dir(model.image_dir.as_deref()?) {
            Ok(path) => path,
            Err(err) => {
                report_once(Path::new("panel"), &err);
                return None;
            }
        };
        let size = layout.pixels(dpi);
        let index = panel_image_index(
            model.selecting,
            model.use_cursor,
            model.current_sel,
            model.items.len(),
        );
        let load = |index: u8| {
            let path = dir.join(format!("{index}.png"));
            cached_bitmap(&path, size)
                .and_then(|bitmap| self.brush(target, &bitmap))
                .inspect_err(|err| report_once(&path, err))
                .ok()
        };
        let brush = load(index).or_else(|| if index != IDLE { load(IDLE) } else { None })?;

        let mut panel = Panel::message_box(model.bg_color, model.border_color);
        if model.panel_backdrop != "acrylic" {
            self.disable_acrylic(hwnd);
        }
        panel.fill.a = match model.panel_backdrop.as_str() {
            "solid" => 1.0,
            "acrylic" if self.enable_acrylic(hwnd) => {
                panel.shadow = None;
                0.6
            }
            _ => 0.92,
        };
        let bleed = panel.bleed();
        let transform = Matrix3x2::scale(
            layout.image_width / size.0 as f32,
            layout.height / size.1 as f32,
        ) * Matrix3x2::translation(bleed + layout.left, bleed);
        unsafe { brush.SetTransform(&transform) };
        panel.image = Some(brush);
        Some(panel)
    }

    fn vertical_nodes(
        model: &Model,
        measurer: &mut TextMeasurer,
        tree: &mut UiTree,
        children: &mut Vec<NodeId>,
    ) -> Result<Layout> {
        let family = model.font_family.to_string();
        let style = TextStyle::new(&family, model.font_size, model.fg_color);
        let (four_chars, mut line_height) = measurer.measure_text("國國國國", &style)?;
        let mut label_width = measurer.measure_text("9.", &style)?.0;
        let mut widest = 0.0_f32;
        let mut rows = Vec::with_capacity(model.items.len());
        for (key, text) in model.selkeys.iter().zip(&model.items) {
            let label = format!("{}.", char::from_u32(*key as u32).unwrap_or('?'));
            let (lw, lh) = measurer.measure_text(&label, &style)?;
            let (tw, th) = measurer.measure_text(text, &style)?;
            label_width = label_width.max(lw);
            widest = widest.max(tw);
            line_height = line_height.max(lh).max(th);
            rows.push((label, lh, text, th));
        }
        let layout = Layout::new(
            model.font_size,
            line_height,
            label_width,
            four_chars,
            widest,
        );
        for (i, (label, lh, text, th)) in rows.into_iter().enumerate() {
            let center = layout.center(i);
            let selected = model.use_cursor && model.current_sel == i;
            if selected {
                children.push(render::panel_node(
                    tree,
                    at(
                        HIGHLIGHT_PAD_X,
                        center - layout.row / 2.0 + HIGHLIGHT_PAD_Y,
                        layout.left - 2.0 * HIGHLIGHT_PAD_X,
                        layout.row - 2.0 * HIGHLIGHT_PAD_Y,
                    ),
                    &[],
                    Some(Panel::highlight(model.highlight_bg_color)),
                )?);
            }
            let fg = if selected {
                model.highlight_fg_color
            } else {
                model.fg_color
            };
            let key_color = if selected { fg } else { model.selkey_color };
            children.push(render::text_node(
                tree,
                at(MARGIN, center - lh / 2.0, layout.label, lh),
                label,
                TextStyle::new(&family, model.font_size, key_color),
            )?);
            let x = MARGIN + layout.label + LABEL_GAP;
            children.push(render::text_node(
                tree,
                at(x, center - th / 2.0, layout.left - x - MARGIN, th),
                text,
                TextStyle::new(&family, model.font_size, fg),
            )?);
        }
        let page_style = TextStyle::new(family, model.font_size / 1.5, model.fg_color);
        let page = format!("{} / {}", model.current_page, model.total_page);
        let (w, h) = measurer.measure_text(&page, &page_style)?;
        children.push(render::text_node(
            tree,
            at((layout.left - w) / 2.0, 9.9 * layout.row - h / 2.0, w, h),
            page,
            page_style,
        )?);
        Ok(layout)
    }

    fn expanded_nodes(
        model: &Model,
        columns: &Columns,
        measurer: &mut TextMeasurer,
        tree: &mut UiTree,
        children: &mut Vec<NodeId>,
    ) -> Result<Layout> {
        const GAP: f32 = 14.0;
        const PAD: f32 = 5.0;
        let family = model.font_family.to_string();
        let style = TextStyle::new(&family, model.font_size, model.fg_color);
        let mut line_height = measurer.measure_text("國國國國", &style)?.1;
        let mut label_width = measurer.measure_text("9.", &style)?.0;
        let mut labels = Vec::new();
        for &key in &model.selkeys {
            let label = format!("{}.", char::from_u32(key as u32).unwrap_or('?'));
            let (w, h) = measurer.measure_text(&label, &style)?;
            label_width = label_width.max(w);
            line_height = line_height.max(h);
            labels.push((label, h));
        }

        let mut pages = Vec::new();
        for items in columns.visible() {
            let mut width = 0.0_f32;
            let mut rows = Vec::with_capacity(items.len());
            for text in items {
                let (w, h) = measurer.measure_text(text, &style)?;
                width = width.max(w);
                line_height = line_height.max(h);
                rows.push((text, h));
            }
            pages.push((width, rows));
        }
        let mut layout = Layout::new(model.font_size, line_height, label_width, 0.0, 0.0);
        // Keep the footer clear for configurations with a tenth selection key.
        let row = layout.row * 9.0 / labels.len().max(9) as f32;
        let center = |i: usize| (i + 1) as f32 * row;
        for (i, (label, h)) in labels.into_iter().enumerate() {
            children.push(render::text_node(
                tree,
                at(MARGIN, center(i) - h / 2.0, label_width, h),
                label,
                TextStyle::new(&family, model.font_size, model.selkey_color),
            )?);
        }

        let mut footer = Vec::new();
        if columns.first > 0 {
            footer.push(("‹".to_string(), MARGIN + label_width / 2.0, false));
        }
        let more = columns.first + pages.len() < model.total_page as usize;
        let mut x = MARGIN + label_width + GAP;
        for (offset, (width, rows)) in pages.into_iter().enumerate() {
            let page = columns.first + offset + 1;
            let active = page == model.current_page as usize;
            if active {
                let mut strip = Panel::highlight(model.highlight_bg_color);
                strip.fill.a = 0.15;
                strip.corner_radius = PAD;
                children.push(render::panel_node(
                    tree,
                    at(x - PAD, row / 2.0, width + 2.0 * PAD, 9.0 * layout.row),
                    &[],
                    Some(strip),
                )?);
                let mut highlight = Panel::highlight(model.highlight_bg_color);
                highlight.corner_radius = PAD;
                children.push(render::panel_node(
                    tree,
                    at(
                        x - PAD,
                        center(model.current_sel) - row / 2.0 + HIGHLIGHT_PAD_Y,
                        width + 2.0 * PAD,
                        row - 2.0 * HIGHLIGHT_PAD_Y,
                    ),
                    &[],
                    Some(highlight),
                )?);
            }
            for (i, (text, h)) in rows.into_iter().enumerate() {
                let color = if active && i == model.current_sel {
                    model.highlight_fg_color
                } else {
                    model.fg_color
                };
                children.push(render::text_node(
                    tree,
                    at(x, center(i) - h / 2.0, width, h),
                    text,
                    TextStyle::new(&family, model.font_size, color),
                )?);
            }
            footer.push((page.to_string(), x + width / 2.0, active));
            x += width + GAP;
        }
        layout.left = x - GAP + MARGIN;
        if more {
            footer.push(("›".to_string(), layout.left, false));
            layout.left += MARGIN;
        }
        for (text, x, active) in footer {
            let mut color = model.fg_color;
            color.a *= 0.65;
            if active {
                color = model.highlight_bg_color;
            }
            let style = TextStyle::new(&family, model.font_size / 1.5, color);
            let (w, h) = measurer.measure_text(&text, &style)?;
            children.push(render::text_node(
                tree,
                at(x - w / 2.0, 9.9 * layout.row - h / 2.0, w, h),
                text,
                style,
            )?);
        }
        Ok(layout)
    }

    pub(super) fn scene(
        &self,
        model: &Model,
        factory: &IDWriteFactory1,
        target: &ID2D1DeviceContext,
        hwnd: HWND,
        dpi: f32,
    ) -> Result<Option<Scene>> {
        let mut measurer = TextMeasurer::new(factory);
        let mut tree = UiTree::new();
        // Keep the fractional row centers until Direct2D maps DIPs to device pixels.
        tree.disable_rounding();
        let mut children = Vec::new();
        let mut layout = if let Some(columns) = &model.columns {
            Self::expanded_nodes(model, columns, &mut measurer, &mut tree, &mut children)?
        } else {
            Self::vertical_nodes(model, &mut measurer, &mut tree, &mut children)?
        };
        let panel = match self.image_panel(model, &layout, target, hwnd, dpi) {
            Some(panel) => panel,
            None if model.columns.is_some() => {
                self.disable_acrylic(hwnd);
                layout.image_width = 0.0;
                Panel::message_box(model.bg_color, model.border_color)
            }
            None => return Ok(None),
        };
        let bleed = panel.bleed();
        let width = layout.left + layout.image_width;
        let boxed = render::panel_node(
            &mut tree,
            at(bleed, bleed, width, layout.height),
            &children,
            Some(panel),
        )?;
        let root = tree.new_with_children(
            Style {
                size: Size {
                    width: length(width + 2.0 * bleed),
                    height: length(layout.height + 2.0 * bleed),
                },
                ..Default::default()
            },
            &[boxed],
        )?;
        let size = render::compute_layout(&mut tree, root, &mut measurer)?;
        Ok(Some(Scene {
            tree,
            measurer,
            root,
            frame: FrameGeometry::new(bleed, size),
        }))
    }
}

fn at(left: f32, top: f32, width: f32, height: f32) -> Style {
    Style {
        position: Position::Absolute,
        inset: Rect {
            left: length(left),
            top: length(top),
            right: auto(),
            bottom: auto(),
        },
        size: Size {
            width: length(width),
            height: length(height),
        },
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proportions_follow_the_artwork() {
        let layout = Layout::new(20.0, 26.0, 16.0, 80.0, 40.0);
        assert_eq!(layout.row, 32.0);
        assert_eq!(layout.height, 10.8 * layout.row);
        assert_eq!(layout.image_width, 2.0 * layout.height / 3.0);
        assert_eq!(fade_width(layout.image_width), 0.15 * layout.image_width);
        assert_eq!(layout.pixels(192.0), (461, 691));
        assert_eq!(layout.left, 2.0 * MARGIN + 16.0 + LABEL_GAP + 80.0);
        for k in 1..=9 {
            assert_eq!(layout.center(k - 1), k as f32 * layout.row);
        }
        let long = Layout::new(20.0, 35.0, 16.0, 80.0, 120.0);
        assert_eq!(long.left, layout.left + 40.0);
        assert_eq!(long.row, 35.0);
    }

    #[test]
    fn image_matches_visible_highlight() {
        assert_eq!(panel_image_index(false, true, 0, 9), 10);
        assert_eq!(panel_image_index(true, true, 0, 9), 1);
        assert_eq!(panel_image_index(true, true, 8, 9), 9);
        assert_eq!(panel_image_index(true, false, 3, 9), 10);
        assert_eq!(panel_image_index(true, true, 2, 2), 10);
    }

    #[test]
    fn image_directory_defaults_to_user_panel() {
        assert_eq!(image_dir("").unwrap(), user_dir().unwrap().join("panel"));
        let path = r"D:\候選圖";
        assert_eq!(image_dir(path).unwrap(), Path::new(path));
    }
}
