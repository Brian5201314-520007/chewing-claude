// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 Kan-Ru Chen

mod panel_image;

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use anyhow::{Context, Result};
use chewing::input::keysym::{Keysym, SYM_DOWN, SYM_LEFT, SYM_RETURN, SYM_RIGHT, SYM_UP};
use log::error;
use scoped_error::expect_error;
use taffy::{
    JustifyContent, Line, Position,
    geometry::{Rect as TaffyRect, Size as TaffySize},
    prelude::{AlignItems, Display, FlexDirection, Style, auto, length},
    style_helpers::{line, repeat, span},
    tree::NodeId,
};
use windows::Win32::{
    Foundation::{
        E_FAIL, E_INVALIDARG, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, TRUE, WPARAM,
    },
    Graphics::{
        Direct2D::{
            Common::D2D1_COLOR_F, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1CreateFactory,
            ID2D1DeviceContext, ID2D1Factory1,
        },
        DirectComposition::IDCompositionTarget,
        DirectWrite::{DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory1},
        Dxgi::{
            Common::DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_PRESENT, DXGI_SWAP_CHAIN_FLAG, IDXGISwapChain1,
        },
        Gdi::{
            BeginPaint, EndPaint, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO,
            MonitorFromPoint, PAINTSTRUCT,
        },
    },
    UI::{
        TextServices::{
            ITfCandidateListUIElement, ITfCandidateListUIElement_Impl, ITfDocumentMgr,
            ITfThreadMgr, ITfUIElement, ITfUIElement_Impl, ITfUIElementMgr, TF_CLUIE_COUNT,
            TF_CLUIE_CURRENTPAGE, TF_CLUIE_DOCUMENTMGR, TF_CLUIE_PAGEINDEX, TF_CLUIE_SELECTION,
            TF_CLUIE_STRING,
        },
        WindowsAndMessaging::{
            CS_IME, GWLP_USERDATA, GetWindowLongPtrW, IDC_ARROW, LoadCursorW, RegisterClassExW,
            SWP_NOMOVE, SWP_NOSIZE, WINDOWPOS, WM_NCDESTROY, WM_PAINT, WM_WINDOWPOSCHANGING,
            WNDCLASSEXW, WS_CLIPCHILDREN, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
            WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
        },
    },
};
use windows_core::{
    BOOL, BSTR, ComObject, ComObjectInner, GUID, HSTRING, Interface, PCWSTR,
    Result as WindowsResult, implement, w,
};

use crate::{
    text_service::{
        expansion::{Columns, Expansion},
        ui_elements::UiError,
    },
    ui::{
        gfx::{
            create_render_target, create_swapchain, create_swapchain_bitmap, d3d11_device,
            get_dpi_for_point, get_dpi_for_window, setup_direct_composition,
        },
        render::{self, FrameGeometry, Panel, TextMeasurer, TextStyle, UiTree},
        window::Window,
    },
};

#[implement(ITfUIElement, ITfCandidateListUIElement)]
pub(crate) struct CandidateList {
    thread_mgr: ITfThreadMgr,
    element_id: Cell<u32>,
    parent: HWND,
    inner: Rc<CandidateListInner>,
}

struct CandidateListInner {
    anchor: Cell<Option<RECT>>,
    render_failed: Cell<bool>,
    model: RefCell<Model>,
    view: RefCell<View>,
}

#[derive(Default)]
pub(crate) struct Model {
    pub(crate) items: Vec<String>,
    pub(in crate::text_service) columns: Option<Columns>,
    pub(crate) selkeys: Vec<u16>,
    pub(crate) total_page: u32,
    pub(crate) current_page: u32,
    pub(crate) font_family: HSTRING,
    pub(crate) font_size: f32,
    pub(crate) cand_per_row: u32,
    pub(crate) selecting: bool,
    pub(crate) image_dir: Option<String>,
    pub(crate) panel_backdrop: String,
    pub(crate) use_cursor: bool,
    pub(crate) current_sel: usize,
    pub(crate) selkey_color: D2D1_COLOR_F,
    pub(crate) fg_color: D2D1_COLOR_F,
    pub(crate) bg_color: D2D1_COLOR_F,
    pub(crate) highlight_fg_color: D2D1_COLOR_F,
    pub(crate) highlight_bg_color: D2D1_COLOR_F,
    pub(crate) border_color: D2D1_COLOR_F,
}

pub(crate) enum FilterKeyResult {
    Handled,
    HandledCommit,
    NotHandled,
}

/// Position the visible panel in screen pixels. Shadow bleed may extend past the work area.
fn place_window(anchor: RECT, panel_w: i32, panel_h: i32, work: RECT) -> (i32, i32) {
    let below = work.bottom.saturating_sub(anchor.bottom);
    let above = anchor.top.saturating_sub(work.top);
    let y = if panel_h > below && above > below {
        anchor.top.saturating_sub(panel_h)
    } else {
        anchor.bottom
    };
    // Pin oversized panels to the start, including on negative-coordinate monitors.
    let max_x = work.right.saturating_sub(panel_w).max(work.left);
    let max_y = work.bottom.saturating_sub(panel_h).max(work.top);
    (
        anchor.left.clamp(work.left, max_x),
        y.clamp(work.top, max_y),
    )
}

fn anchor_point(anchor: RECT) -> POINT {
    POINT {
        x: anchor.left,
        y: anchor.top.midpoint(anchor.bottom),
    }
}

extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let this = unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const CandidateListInner;
        if ptr.is_null() {
            // not initialized yet
            return crate::ui::window::wnd_proc(hwnd, msg, wparam, lparam);
        }
        let weak = Weak::from_raw(ptr);
        let this = weak.upgrade();
        let _ = weak.into_raw();
        match this {
            Some(t) => t,
            None => return crate::ui::window::wnd_proc(hwnd, msg, wparam, lparam),
        }
    };
    match msg {
        WM_NCDESTROY => unsafe {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const CandidateListInner;
            let _ = Weak::from_raw(ptr);
            LRESULT(0)
        },
        WM_PAINT => {
            let view = this.view.borrow();
            let model = this.model.borrow();
            let mut ps = PAINTSTRUCT::default();
            unsafe { BeginPaint(hwnd, &mut ps) };
            if let Err(err) = view.on_paint(&model) {
                this.render_failed.set(true);
                error!("Failed to paint candidate list: {err:#}");
            }
            let _ = unsafe { EndPaint(hwnd, &ps) };
            LRESULT(0)
        }
        WM_WINDOWPOSCHANGING => {
            let pos = lparam.0 as *mut WINDOWPOS;
            if let Some(pos) = unsafe { pos.as_mut() }
                && !pos.flags.contains(SWP_NOMOVE)
                && let Some(anchor) = this.anchor.get()
            {
                let point = anchor_point(anchor);
                let dpi = get_dpi_for_point(point);
                let view = this.view.borrow();
                let scene = view.build_scene(&this.model.borrow(), dpi);
                if let Err(err) = &scene {
                    this.render_failed.set(true);
                    error!("Failed to size candidate list: {err:#}");
                }
                if let Ok(Some(scene)) = scene {
                    let (cx, cy) = scene.frame.window_size(dpi);
                    let panel = scene.frame.panel_size();
                    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
                    let mut info = MONITORINFO {
                        cbSize: size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    if cx > 0.0
                        && cy > 0.0
                        && unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() }
                    {
                        let (x, y) = place_window(
                            anchor,
                            (panel.width * (dpi / 96.0)).ceil() as i32,
                            (panel.height * (dpi / 96.0)).ceil() as i32,
                            info.rcWork,
                        );
                        (pos.x, pos.y) = scene.frame.window_origin(x, y, dpi);
                        pos.cx = cx as i32;
                        pos.cy = cy as i32;
                        return LRESULT(0);
                    }
                }
                // SetWindowPos supplied zero sizes. Preserve the previous bounds on failure.
                pos.flags |= SWP_NOMOVE | SWP_NOSIZE;
            }
            LRESULT(0)
        }
        _ => crate::ui::window::wnd_proc(hwnd, msg, wparam, lparam),
    }
}

enum View {
    Dummy,
    Rendered {
        _factory: ID2D1Factory1,
        _dcomptarget: IDCompositionTarget,
        dwrite_factory: IDWriteFactory1,
        target: ID2D1DeviceContext,
        swapchain: IDXGISwapChain1,
        images: panel_image::Images,
        window: Window,
    },
}

const ROW_SPACING: f32 = 4.0;
const COL_SPACING: f32 = 6.0;
const MARGIN: f32 = 10.0;

const HIGHLIGHT_PAD_X: f32 = 4.0;
const HIGHLIGHT_PAD_Y: f32 = 2.0;

struct Scene {
    tree: UiTree,
    measurer: TextMeasurer,
    root: NodeId,
    frame: FrameGeometry,
}

impl View {
    fn rendered(parent: HWND, user_data: Weak<CandidateListInner>) -> Result<View, UiError> {
        expect_error("Failed to create new RenderedView", || {
            let window = Window::new();
            window.create(
                parent,
                w!("ChewingCandidateListWindow"),
                WS_POPUP | WS_CLIPCHILDREN,
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
                user_data.into_raw().cast(),
            );
            unsafe {
                let factory: ID2D1Factory1 =
                    D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
                let dwrite_factory: IDWriteFactory1 =
                    DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
                let device = d3d11_device()?;
                let target = create_render_target(&factory, &device)?;
                let swapchain = create_swapchain(&device, 10, 10)?;
                let dpi = get_dpi_for_window(window.hwnd());
                target.SetDpi(dpi, dpi);
                create_swapchain_bitmap(&swapchain, &target)?;
                let dcomptarget = setup_direct_composition(&device, window.hwnd(), &swapchain)?;
                Ok(View::Rendered {
                    _factory: factory,
                    _dcomptarget: dcomptarget,
                    dwrite_factory,
                    target,
                    swapchain,
                    images: panel_image::Images::default(),
                    window,
                })
            }
        })
    }

    fn window(&self) -> Option<&Window> {
        match self {
            View::Dummy => None,
            View::Rendered { window, .. } => Some(window),
        }
    }

    fn build_scene(&self, model: &Model, dpi: f32) -> Result<Option<Scene>> {
        let View::Rendered {
            dwrite_factory,
            target,
            window,
            images,
            ..
        } = self
        else {
            return Ok(None);
        };
        if model.items.is_empty() {
            return Ok(None);
        }

        if model.columns.is_some() {
            return images.scene(model, dwrite_factory, target, window.hwnd(), dpi);
        }
        if model.image_dir.is_some() {
            match images.scene(model, dwrite_factory, target, window.hwnd(), dpi) {
                Ok(Some(scene)) => return Ok(Some(scene)),
                Ok(None) => {}
                Err(err) => error!("Failed to build panel image layout: {err:#}"),
            }
        }
        images.disable_acrylic(window.hwnd());

        // Original grid for disabled, unavailable, or multi-column images.
        let mut measurer = TextMeasurer::new(dwrite_factory);
        let family = model.font_family.to_string();
        let item_style = TextStyle::new(family.clone(), model.font_size, model.fg_color);
        let selkey_style = TextStyle::new(family.clone(), model.font_size, model.selkey_color);
        let page_style = TextStyle::new(family, model.font_size / 1.5, model.fg_color);

        let items = model.items.len();
        let cols = (model.cand_per_row as usize).clamp(1, items);

        let panel = Panel::message_box(model.bg_color, model.border_color);
        let bleed = panel.bleed();

        let mut tree = UiTree::new();
        let mut grid_children: Vec<NodeId> = Vec::with_capacity(items + 1);

        // highlight
        if model.use_cursor && model.current_sel < items {
            let (row, col) = (model.current_sel / cols, model.current_sel % cols);
            let highlight = render::panel_node(
                &mut tree,
                Style {
                    position: Position::Absolute,
                    inset: TaffyRect {
                        left: length(-HIGHLIGHT_PAD_X),
                        right: length(-HIGHLIGHT_PAD_X),
                        top: length(-HIGHLIGHT_PAD_Y),
                        bottom: length(-HIGHLIGHT_PAD_Y),
                    },
                    grid_row: Line {
                        start: line(row as i16 + 1),
                        end: span(1),
                    },
                    grid_column: Line {
                        start: line(col as i16 + 1),
                        end: span(1),
                    },
                    ..Default::default()
                },
                &[],
                Some(Panel::highlight(model.highlight_bg_color)),
            )?;
            grid_children.push(highlight);
        }

        // sel. text boxes
        for (i, (key, text)) in model.selkeys.iter().zip(model.items.iter()).enumerate() {
            let selected = model.use_cursor && i == model.current_sel;
            let fg = if selected {
                model.highlight_fg_color
            } else {
                model.fg_color
            };

            let selkey = format!("{}.", char::from_u32(*key as u32).unwrap_or('?'));
            let sel_node =
                render::text_node(&mut tree, Style::default(), selkey, selkey_style.clone())?;
            let cand_node = render::text_node(
                &mut tree,
                Style::default(),
                text.clone(),
                TextStyle::new(item_style.font_family.clone(), item_style.font_size, fg),
            )?;
            grid_children.push(tree.new_with_children(
                Style {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::START,
                    ..Default::default()
                },
                &[sel_node, cand_node],
            )?);
        }

        let grid = tree.new_with_children(
            Style {
                display: Display::Grid,
                position: Position::Relative,
                grid_template_columns: vec![repeat(cols as u16, vec![auto()])],
                grid_auto_rows: vec![auto()],
                gap: TaffySize {
                    width: length(COL_SPACING),
                    height: length(ROW_SPACING),
                },
                justify_items: AlignItems::START,
                align_items: AlignItems::START,
                ..Default::default()
            },
            &grid_children,
        )?;

        let badge = render::text_node(
            &mut tree,
            Style::default(),
            format!("{} / {}", model.current_page, model.total_page),
            page_style,
        )?;
        let page_row = tree.new_with_children(
            Style {
                display: Display::Flex,
                justify_content: JustifyContent::END,
                ..Default::default()
            },
            &[badge],
        )?;

        let content = tree.new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                gap: TaffySize {
                    width: length(0.0),
                    height: length(ROW_SPACING),
                },
                ..Default::default()
            },
            &[grid, page_row],
        )?;

        let boxed = render::panel_node(
            &mut tree,
            Style {
                display: Display::Flex,
                padding: TaffyRect {
                    left: length(MARGIN),
                    right: length(MARGIN),
                    top: length(MARGIN),
                    bottom: length(MARGIN),
                },
                ..Default::default()
            },
            &[content],
            Some(panel),
        )?;

        let root = tree.new_with_children(
            Style {
                padding: TaffyRect {
                    left: length(bleed),
                    right: length(bleed),
                    top: length(bleed),
                    bottom: length(bleed),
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

    fn on_paint(&self, model: &Model) -> Result<()> {
        let View::Rendered {
            target,
            swapchain,
            window,
            ..
        } = self
        else {
            return Ok(());
        };
        let dpi = get_dpi_for_window(window.hwnd());
        let Some(mut scene) = self.build_scene(model, dpi)? else {
            return Ok(());
        };
        let (hw_width, hw_height) = scene.frame.window_size(dpi);

        unsafe {
            target.SetTarget(None);
            swapchain.ResizeBuffers(
                0,
                hw_width as u32,
                hw_height as u32,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_SWAP_CHAIN_FLAG(0),
            )?;
            target.SetDpi(dpi, dpi);
        }
        create_swapchain_bitmap(swapchain, target)?;

        unsafe {
            target.BeginDraw();
            if model.image_dir.is_some() || model.columns.is_some() {
                target.Clear(None);
            }
            render::paint(
                &scene.tree,
                scene.root,
                target,
                &mut scene.measurer,
                taffy::geometry::Point { x: 0.0, y: 0.0 },
            )?;
            target.EndDraw(None, None)?;

            swapchain
                .Present(1, DXGI_PRESENT(0))
                .ok()
                .context("unable to present buffer")?;
        }

        Ok(())
    }
}

impl CandidateList {
    pub(crate) fn window_register_class(hinst: HINSTANCE) {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_IME,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            lpszMenuName: PCWSTR::null(),
            lpszClassName: w!("ChewingCandidateListWindow"),
            ..Default::default()
        };
        unsafe { RegisterClassExW(&wc) };
    }
    pub(crate) fn new(parent: HWND, thread_mgr: ITfThreadMgr) -> Result<ComObject<CandidateList>> {
        let ui_manager: ITfUIElementMgr = thread_mgr.cast()?;
        let inner = Rc::new(CandidateListInner {
            anchor: Cell::new(None),
            render_failed: Cell::new(false),
            model: RefCell::new(Model::default()),
            view: RefCell::new(View::Dummy),
        });
        let candidate_list = CandidateList {
            thread_mgr,
            element_id: Cell::new(0),
            parent,
            inner,
        }
        .into_object();
        let mut should_show = TRUE;
        let mut ui_element_id = 0;
        let ui_element: ITfUIElement = candidate_list.cast()?;
        unsafe {
            ui_manager.BeginUIElement(&ui_element, &mut should_show, &mut ui_element_id)?;
            candidate_list.set_element_id(ui_element_id);
            candidate_list.Show(should_show)?;
        }
        Ok(candidate_list)
    }
    pub(crate) fn end_ui_element(&self) {
        let Ok(ui_manager) = self.thread_mgr.cast::<ITfUIElementMgr>() else {
            error!("unable to cast thread manager to ITfUIElementMgr");
            return;
        };
        unsafe {
            if let Err(error) = ui_manager.EndUIElement(self.element_id.get()) {
                error!("Error calling EndUIElement on CandidateList: {error}");
            }
        }
    }
    fn set_element_id(&self, id: u32) {
        self.element_id.set(id);
    }
    fn update_ui_element(&self) {
        let Ok(ui_manager) = self.thread_mgr.cast::<ITfUIElementMgr>() else {
            error!("unable to cast thread manager to ITfUIElementMgr");
            return;
        };
        unsafe {
            if let Err(error) = ui_manager.UpdateUIElement(self.element_id.get()) {
                error!("Error calling UpdateUIElement on CandidateList: {error}");
            }
        }
    }
    pub(crate) fn set_model(&self, model: Model) {
        *self.inner.model.borrow_mut() = model;
        self.update_ui_element();
    }
    pub(in crate::text_service) fn has_window(&self) -> bool {
        self.inner.view.borrow().window().is_some()
    }
    pub(in crate::text_service) fn show_page(&self, state: &Expansion) -> Result<()> {
        {
            let mut model = self.inner.model.borrow_mut();
            let page = state.page as u32 + 1;
            if page != model.current_page {
                model.items = state.current_items().to_vec();
                model.current_page = page;
            }
            model.current_sel = state.row;
            model.columns = state.snapshot();
        }
        self.inner.render_failed.set(false);
        self.update_ui_element();
        self.reposition();
        self.show();
        anyhow::ensure!(
            !self.inner.render_failed.get(),
            "Candidate rendering failed"
        );
        Ok(())
    }
    pub(crate) fn filter_key_event(&self, ksym: Keysym) -> FilterKeyResult {
        let mut res = FilterKeyResult::NotHandled;
        {
            let mut model = self.inner.model.borrow_mut();
            let old_sel = model.current_sel;
            let uiless_mode = self.inner.view.borrow().window().is_none();
            if uiless_mode {
                match ksym {
                    SYM_DOWN | SYM_RIGHT => {
                        model.current_sel = model
                            .current_sel
                            .saturating_add(1)
                            .clamp(0, model.items.len() - 1);
                    }
                    SYM_UP | SYM_LEFT => {
                        model.current_sel = model.current_sel.saturating_sub(1);
                    }
                    SYM_RETURN => {
                        res = FilterKeyResult::HandledCommit;
                    }
                    _ => res = FilterKeyResult::NotHandled,
                }
            } else {
                let cand_per_row = model.cand_per_row as usize;
                match ksym {
                    SYM_UP => {
                        if model.current_sel >= cand_per_row {
                            model.current_sel -= cand_per_row;
                        }
                    }
                    SYM_DOWN => {
                        if model.current_sel + cand_per_row < model.items.len() {
                            model.current_sel += cand_per_row;
                        }
                    }
                    SYM_LEFT => {
                        if cand_per_row > 1 {
                            model.current_sel = model.current_sel.saturating_sub(1);
                        }
                    }
                    SYM_RIGHT => {
                        if cand_per_row > 1 {
                            model.current_sel = model
                                .current_sel
                                .saturating_add(1)
                                .clamp(0, model.items.len() - 1);
                        }
                    }
                    SYM_RETURN => {
                        res = FilterKeyResult::HandledCommit;
                    }
                    _ => res = FilterKeyResult::NotHandled,
                }
            }

            if model.current_sel != old_sel {
                res = FilterKeyResult::Handled;
            }
        }
        // Highlight changes can switch between the picture and the original grid.
        if matches!(res, FilterKeyResult::Handled) && self.inner.model.borrow().image_dir.is_some()
        {
            self.reposition();
        }
        self.update_ui_element();
        res
    }
    pub(crate) fn current_sel(&self) -> usize {
        self.inner.model.borrow().current_sel
    }
    pub(crate) fn current_phrase(&self) -> String {
        let sel = self.current_sel();
        self.inner.model.borrow().items[sel].clone()
    }
    pub(crate) fn reposition(&self) {
        if let Some(anchor) = self.inner.anchor.get() {
            self.set_position(anchor);
        }
    }
    pub(crate) fn set_position(&self, anchor: RECT) {
        self.inner.anchor.set(Some(anchor));
        let view = self.inner.view.borrow();
        if let Some(window) = view.window() {
            window.set_position(anchor.left, anchor.bottom);
        }
    }
    pub(crate) fn show(&self) {
        if let Some(window) = self.inner.view.borrow().window() {
            window.refresh();
            window.show();
        }
    }
    pub(crate) fn hide(&self) {
        if let Some(window) = self.inner.view.borrow().window() {
            window.hide();
        }
    }
}

impl ITfUIElement_Impl for CandidateList_Impl {
    fn GetDescription(&self) -> WindowsResult<BSTR> {
        Ok(BSTR::from("Candidate List"))
    }

    fn GetGUID(&self) -> WindowsResult<GUID> {
        Ok(GUID::from_u128(0x4b7f55c3_2ae5_4077_a1c0_d17c5cb3c88a))
    }

    fn Show(&self, show: BOOL) -> WindowsResult<()> {
        if show.as_bool() {
            let inner = Rc::downgrade(&self.inner);
            let view = View::rendered(self.parent, inner).map_err(|_| E_FAIL)?;
            self.inner.view.replace(view);
            self.show();
        } else {
            self.inner.view.replace(View::Dummy);
        }
        Ok(())
    }

    fn IsShown(&self) -> WindowsResult<BOOL> {
        Ok(self.inner.view.borrow().window().is_some().into())
    }
}

impl ITfCandidateListUIElement_Impl for CandidateList_Impl {
    fn GetUpdatedFlags(&self) -> WindowsResult<u32> {
        Ok(TF_CLUIE_DOCUMENTMGR
            | TF_CLUIE_COUNT
            | TF_CLUIE_SELECTION
            | TF_CLUIE_STRING
            | TF_CLUIE_PAGEINDEX
            | TF_CLUIE_CURRENTPAGE)
    }

    fn GetDocumentMgr(&self) -> WindowsResult<ITfDocumentMgr> {
        unsafe { self.thread_mgr.GetFocus() }
    }

    fn GetCount(&self) -> WindowsResult<u32> {
        let model = self.inner.model.borrow();
        Ok(model.items.len() as u32)
    }

    fn GetSelection(&self) -> WindowsResult<u32> {
        let model = self.inner.model.borrow();
        Ok(model.current_sel as u32)
    }

    fn GetString(&self, uindex: u32) -> WindowsResult<BSTR> {
        let model = self.inner.model.borrow();
        if uindex as usize >= model.items.len() {
            return Err(E_INVALIDARG.into());
        }
        Ok(BSTR::from(model.items[uindex as usize].clone()))
    }

    fn GetPageIndex(
        &self,
        _pindex: *mut u32,
        _usize: u32,
        pupagecnt: *mut u32,
    ) -> WindowsResult<()> {
        unsafe {
            *pupagecnt = 1; // Assuming single page for simplicity
        }
        Ok(())
    }

    fn SetPageIndex(&self, _pindex: *const u32, _upagecnt: u32) -> WindowsResult<()> {
        Ok(())
    }

    fn GetCurrentPage(&self) -> WindowsResult<u32> {
        Ok(0) // Assuming single page for simplicity
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn place_below_including_exact_fit() {
        assert_eq!(
            place_window(rect(20, 30, 21, 40), 40, 60, rect(0, 0, 100, 100)),
            (20, 40)
        );
    }

    #[test]
    fn place_above_when_bottom_is_too_close() {
        assert_eq!(
            place_window(rect(20, 75, 21, 85), 40, 60, rect(0, 0, 100, 100)),
            (20, 15)
        );
    }

    #[test]
    fn use_larger_side_when_neither_fits() {
        let work = rect(0, 10, 100, 110);
        assert_eq!(place_window(rect(20, 65, 21, 75), 40, 60, work), (20, 10));
        assert_eq!(place_window(rect(20, 45, 21, 55), 40, 60, work), (20, 50));
    }

    #[test]
    fn clamp_right_edge_and_oversized_panels_on_secondary_monitor() {
        let work = rect(-200, -100, -100, 0);
        let anchor = rect(-115, -90, -110, -80);
        assert_eq!(place_window(anchor, 40, 60, work), (-140, -80));
        assert_eq!(place_window(anchor, 120, 130, work), (-200, -100));
    }
}
