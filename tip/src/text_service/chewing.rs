// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 Kan-Ru Chen

use std::cell::{Cell, Ref, RefCell, RefMut};
use std::ffi::c_void;
use std::mem;
use std::rc::{Rc, Weak};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use chewing::editor::zhuyin_layout::{self, KeyboardLayoutCompat, SyllableEditor};
use chewing::editor::{
    CharacterForm, ConversionEngineKind, Editor, EditorError, EditorKeyBehavior, LanguageMode,
    UserPhraseAddDirection,
};
use chewing::input::keycode::Keycode;
use chewing::input::keymap::{
    DVORAK_MAP, INVERTED_COLEMAK_DH_ANSI_MAP, INVERTED_COLEMAK_DH_ORTH_MAP, INVERTED_COLEMAK_MAP,
    INVERTED_DVORAK_MAP, INVERTED_QGMLWY_MAP, INVERTED_WORKMAN_MAP,
};
use chewing::input::keysym::{Keysym, SYM_CAPSLOCK, SYM_LEFTSHIFT, SYM_RIGHTSHIFT, SYM_SPACE};
use chewing::input::{KeyState, KeyboardEvent, keycode, keysym};
use chewing::zhuyin::Syllable;
use chewing_tip_core::config::{ChewingTsfConfig, Config};
use chewing_tip_core::shell::open_url;
use log::{debug, error, info};
use scoped_error::impl_context_error;
use scoped_error::{ErrorExt, expect_error};
use windows::Win32::Foundation::{GetLastError, HINSTANCE, POINT, RECT};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, VK_DOWN, VK_NUMPAD1, VK_NUMPAD9, VK_PRIOR,
};
use windows::Win32::UI::TextServices::{
    GUID_COMPARTMENT_EMPTYCONTEXT, GUID_COMPARTMENT_KEYBOARD_DISABLED,
    GUID_COMPARTMENT_KEYBOARD_OPENCLOSE, GUID_LBI_INPUTMODE, ITfCompartmentMgr, ITfCompositionSink,
    ITfContext, TF_ATTR_INPUT, TF_DISPLAYATTRIBUTE, TF_ES_ASYNC, TF_ES_READ, TF_ES_READWRITE,
    TF_ES_SYNC, TF_LBI_STYLE_BTN_BUTTON, TF_LBI_STYLE_BTN_MENU, TF_LS_DOT, TF_LS_SOLID,
    TF_SD_READONLY,
};
use windows::Win32::UI::TextServices::{
    ITfComposition, ITfLangBarItemButton, ITfLangBarItemMgr, ITfThreadMgr,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CheckMenuItem, EnableMenuItem, GetCursorPos, HICON, HMENU, MB_ICONWARNING, MF_CHECKED,
    MF_ENABLED, MF_GRAYED, MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_LEFTBUTTON,
    TPM_NONOTIFY, TPM_RETURNCMD, TrackPopupMenu,
};
use windows_core::{ComObject, ComObjectInner, GUID, HSTRING, Interface};
use zhconv::{Variant, zhconv};

use super::CommandType;
use super::GUID_INPUT_DISPLAY_ATTRIBUTE_1;
use super::GUID_INPUT_DISPLAY_ATTRIBUTE_2;
use super::display_attribute::register_display_attribute;
use super::edit_session::InsertText;
use super::edit_session::{EndComposition, SelectionRect, SetCompositionString};
use super::expansion::{Action, Expansion, page_keys};
use super::key_event::SystemKeyboardEvent;
use super::lang_bar::LangBarButton;
use super::menu::Menu;
use super::resources::*;
use super::theme::{ThemeDetector, WindowsTheme};
use super::ui_elements::{CandidateList, FilterKeyResult, Model, Notification, NotificationModel};
use crate::com::G_HINSTANCE;
use crate::keybind::Keybinding;
use crate::text_service::TextService;
use crate::text_service::edit_session::request_edit_session;
use crate::text_service::icons::LangIconSet;
use crate::text_service::key_event::{KeymapOp, SimulatedKeyboard};
use crate::text_service::lang_bar::LangBarFactory;
use crate::ui::gfx::color_s;

const GUID_MODE_BUTTON: GUID = GUID::from_u128(0xB59D51B9_B832_40D2_9A8D_56959372DDC7);
const GUID_SHAPE_TYPE_BUTTON: GUID = GUID::from_u128(0x5325DBF5_5FBE_467B_ADF0_2395BE9DD2BB);
const GUID_SETTINGS_BUTTON: GUID = GUID::from_u128(0x4FAFA520_2104_407E_A532_9F1AAB7751CD);

pub(crate) const CLSID_TEXT_SERVICE: GUID = GUID::from_u128(0x13F2EF08_575C_4D8C_88E0_F67BB8052B84);

impl_context_error!(TsfError);

const SEL_KEYS: [&str; 6] = [
    "1234567890",
    "asdfghjkl;",
    "asdfzxcv89",
    "asdfjkl789",
    "aoeuhtn789",
    "1234qweras",
];

struct CandidatePage {
    items: Vec<String>,
    total_page: u32,
    current_page: u32,
}

impl CandidatePage {
    fn read(editor: &Editor) -> Result<Self, EditorError> {
        let total_page = editor.total_page()? as u32;
        let current_page = editor.current_page_no()? as u32 + 1;
        let mut items = editor.paginated_candidates()?;
        items.truncate(editor.editor_options().candidates_per_page);
        Ok(Self {
            items,
            total_page,
            current_page,
        })
    }

    fn preview(editor: &mut Editor) -> Result<Self, EditorError> {
        // Always restore the cursor before propagating either error.
        let page = editor.start_selecting().and_then(|()| Self::read(editor));
        let cancelled = editor.cancel_selecting();
        let page = page?;
        cancelled?;
        Ok(page)
    }
}

fn expansion_enabled(cfg: &ChewingTsfConfig, selecting: bool) -> bool {
    cfg.expand_candidates && selecting && cfg.cursor_cand_list && cfg.cand_per_row == 1
}

fn align_page(editor: &mut Editor, page: usize) -> Result<()> {
    for key in page_keys(editor.current_page_no()?, page) {
        editor.process_keyevent(KeyboardEvent::builder().ksym(key).build());
    }
    if editor.current_page_no()? != page {
        bail!("Failed to reach candidate page {page}");
    }
    Ok(())
}

fn expanded_index(vk: u16, key: Keysym, keys: &str) -> Option<usize> {
    if (VK_NUMPAD1.0..=VK_NUMPAD9.0).contains(&vk) {
        return Some(usize::from(vk - VK_NUMPAD1.0));
    }
    if key.is_unicode() {
        return keys
            .chars()
            .position(|c| c == key.to_unicode().to_ascii_lowercase());
    }
    None
}

fn preview_keymap(vk: u16, keymap: KeymapOp) -> KeymapOp {
    // A simulated layout can translate the shared scan code of Down into KP2.
    if (VK_PRIOR.0..=VK_DOWN.0).contains(&vk) {
        KeymapOp::None
    } else {
        keymap
    }
}

fn preview_index(editor: &Editor, vk: u16, evt: KeyboardEvent) -> Option<usize> {
    // Navigation keys share scan codes with the keypad. Use the original virtual
    // key so neither those keys nor remapped top-row digits select a candidate.
    if (VK_NUMPAD1.0..=VK_NUMPAD9.0).contains(&vk)
        && evt.is_state_on(KeyState::NumLock)
        && !editor.is_selecting()
        && !editor.is_empty()
        && !editor.entering_syllable()
    {
        Some(usize::from(vk - VK_NUMPAD1.0))
    } else {
        None
    }
}

fn select_preview_candidate(editor: &mut Editor, index: usize) -> bool {
    let result: Result<bool, scoped_error::Error> =
        expect_error("Failed to select preview candidate", || {
            editor.start_selecting()?;
            // paginated_candidates includes all subsequent pages.
            if index >= editor.editor_options().candidates_per_page
                || index >= editor.paginated_candidates()?.len()
            {
                return Ok(false);
            }
            editor.select(index)?;
            Ok(true)
        });
    match result {
        Ok(true) => return true,
        Ok(false) => {}
        Err(error) => error!("{}", error.report()),
    }
    if let Err(error) = editor.cancel_selecting() {
        error!("Failed to cancel candidate selection: {error}");
    }
    false
}

#[derive(Debug)]
enum ShiftKeyState {
    Down(Instant),
    Consumed,
    Up,
}

impl ShiftKeyState {
    fn release(&mut self) -> Option<Duration> {
        let duration = match self {
            ShiftKeyState::Down(instant) => Some(instant.elapsed()),
            ShiftKeyState::Consumed | ShiftKeyState::Up => None,
        };
        *self = ShiftKeyState::Up;
        duration
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TsfLangMode {
    Chinese,
    English,
    DisabledChinese,
    DisabledEnglish,
}

impl TsfLangMode {
    fn is_disabled(&self) -> bool {
        matches!(
            self,
            TsfLangMode::DisabledChinese | TsfLangMode::DisabledEnglish
        )
    }
}

impl From<TsfLangMode> for LanguageMode {
    fn from(value: TsfLangMode) -> Self {
        match value {
            TsfLangMode::Chinese => LanguageMode::Chinese,
            TsfLangMode::English => LanguageMode::English,
            TsfLangMode::DisabledChinese => LanguageMode::Chinese,
            TsfLangMode::DisabledEnglish => LanguageMode::English,
        }
    }
}

impl PartialEq<LanguageMode> for TsfLangMode {
    fn eq(&self, other: &LanguageMode) -> bool {
        matches!(
            (self, other),
            (TsfLangMode::Chinese, LanguageMode::Chinese)
                | (TsfLangMode::English, LanguageMode::English)
        )
    }
}

pub(super) struct CompositionString {
    pub(super) commit: String,
    pub(super) preedit: String,
    pub(super) segments: Vec<(usize, usize)>,
    pub(super) cursor: usize,
}

pub(super) struct ChewingTextService {
    thread_mgr: ITfThreadMgr,
    tid: u32,
    input_da_atom: [VARIANT; 2],
    _menu: Menu,
    popup_menu: HMENU,
    lang_icons: LangIconSet,
    lang_bar_buttons: Vec<ITfLangBarItemButton>,
    composition_sink: ITfCompositionSink,

    switch_lang_button: ComObject<LangBarButton>,
    switch_shape_button: ComObject<LangBarButton>,
    ime_mode_button: ComObject<LangBarButton>,

    lang_mode: Cell<TsfLangMode>,
    pending_lang_mode_change: Cell<bool>,

    has_focus: bool,
    output_simp_chinese: bool,
    shift_key_state: ShiftKeyState,
    cfg: Config,
    kbtype: KeyboardLayoutCompat,
    keymap: KeymapOp,
    keybindings: Vec<Keybinding>,
    chewing_editor: Editor,
    notification: Option<ComObject<Notification>>,
    candidate_list: Option<ComObject<CandidateList>>,
    expansion: Option<Expansion>,
    composition: Rc<RefCell<Option<ITfComposition>>>,
    pending_edit: Weak<RefCell<Option<CompositionString>>>,
}

impl ChewingTextService {
    pub(super) fn new(
        thread_mgr: ITfThreadMgr,
        tid: u32,
        ts: ComObject<TextService>,
    ) -> Result<ChewingTextService> {
        let da = TF_DISPLAYATTRIBUTE {
            lsStyle: TF_LS_DOT,
            bAttr: TF_ATTR_INPUT,
            ..Default::default()
        };
        let input_da_atom_1 = register_display_attribute(&GUID_INPUT_DISPLAY_ATTRIBUTE_1, da)?;
        let da = TF_DISPLAYATTRIBUTE {
            lsStyle: TF_LS_SOLID,
            bAttr: TF_ATTR_INPUT,
            ..Default::default()
        };
        let input_da_atom_2 = register_display_attribute(&GUID_INPUT_DISPLAY_ATTRIBUTE_2, da)?;

        let g_hinstance = HINSTANCE(G_HINSTANCE.load(Ordering::Relaxed) as *mut c_void);
        let menu = Menu::load(g_hinstance, IDR_MENU);

        CandidateList::window_register_class(g_hinstance);
        Notification::window_register_class(g_hinstance);

        let lang_bar_item_mgr: ITfLangBarItemMgr = thread_mgr.cast()?;
        info!("Detected theme info: {:?}", ThemeDetector::get_theme_info());

        // Create a small factory to reduce repetition when creating the langbar buttons.
        let popup_menu = menu.sub_menu(0);
        let factory = LangBarFactory::new(
            g_hinstance,
            lang_bar_item_mgr.clone(),
            thread_mgr.clone(),
            popup_menu,
        );

        let switch_lang_button = factory.create_button(
            GUID_MODE_BUTTON,
            TF_LBI_STYLE_BTN_BUTTON,
            IDS_SWITCH_LANG,
            IDI_CHI,
            HMENU::default(),
            ID_SWITCH_LANG,
        )?;

        info!("Add language bar buttons to toggle full shape/half shape modes");
        let switch_shape_button = factory.create_button(
            GUID_SHAPE_TYPE_BUTTON,
            TF_LBI_STYLE_BTN_BUTTON,
            IDS_SWITCH_SHAPE,
            IDI_HALF_SHAPE,
            HMENU::default(),
            ID_SWITCH_SHAPE,
        )?;

        info!("Add button for settings and others, may open a popup menu");
        let settings_button = factory.create_button(
            GUID_SETTINGS_BUTTON,
            TF_LBI_STYLE_BTN_MENU,
            IDS_SETTINGS,
            IDI_CONFIG,
            popup_menu,
            0,
        )?;

        // Windows 8 systray IME mode icon
        info!("Add systray IME mode icon to switch Chinese/English modes");
        let ime_mode_button = factory.create_button(
            GUID_LBI_INPUTMODE,
            TF_LBI_STYLE_BTN_BUTTON,
            IDS_SWITCH_LANG,
            IDI_CHI,
            HMENU::default(),
            ID_MODE_ICON,
        )?;

        let lang_bar_buttons = vec![
            switch_lang_button.cast()?,
            switch_shape_button.cast()?,
            settings_button.cast()?,
            ime_mode_button.cast()?,
        ];

        Config::grant_sandbox_access();

        let cfg = Config::from_reg().unwrap_or_else(|error| {
            error!("unable to load config: {error}");
            Config::default()
        });

        // Initialize a temp editor, this will be replaced in init_chewing_context.
        let editor = Editor::chewing(None, None)?;

        let mut cts = ChewingTextService {
            thread_mgr,
            tid,
            composition_sink: ts.cast()?,
            input_da_atom: [input_da_atom_1, input_da_atom_2],
            _menu: menu,
            popup_menu,
            lang_icons: LangIconSet::load(),
            lang_mode: Cell::new(TsfLangMode::English),
            has_focus: true,
            output_simp_chinese: Default::default(),
            shift_key_state: ShiftKeyState::Up,
            cfg,
            kbtype: KeyboardLayoutCompat::Default,
            keymap: KeymapOp::None,
            keybindings: vec![],
            chewing_editor: editor,
            lang_bar_buttons,
            switch_lang_button,
            switch_shape_button,
            ime_mode_button,
            notification: Default::default(),
            candidate_list: Default::default(),
            expansion: None,
            composition: Default::default(),
            pending_edit: Weak::new(),
            pending_lang_mode_change: Cell::new(false),
        };

        if let Err(error) = cts.init_openclose(tid) {
            error!("unable to initialize openclose: {error:#}");
        }

        if let Err(error) = cts.init_chewing_context() {
            error!("unable to initialize chewing: {error:#}");
        }

        chewing_tip_core::update::check_for_update();

        Ok(cts)
    }

    pub(super) fn deactivate(mut self) -> ITfThreadMgr {
        if let Ok(lang_bar_item_mgr) = self.thread_mgr.cast::<ITfLangBarItemMgr>() {
            for button in self.lang_bar_buttons.drain(0..) {
                if let Err(error) = unsafe { lang_bar_item_mgr.RemoveItem(&button) } {
                    error!("unable to remove lang bar item: {error}");
                }
            }
        }
        // TSF doc: The corresponding ITfTextInputProcessor::Deactivate
        // method that shuts down the text service must release all references
        // to the ptim parameter.
        self.thread_mgr
    }

    pub(super) fn on_kill_focus(&mut self, context: Option<ITfContext>) {
        debug!("on_kill_focus");
        self.has_focus = false;
        if self.is_composing()
            && let Some(context) = context
        {
            self.end_composition(&context);
        }
        self.hide_candidates();
        self.hide_message();
    }

    pub(super) fn on_focus(&mut self) {
        debug!("on_focus");
        self.has_focus = true;
    }

    pub(super) fn on_thread_focus(&mut self) -> Result<()> {
        let _ = self.cfg.reload_if_needed();
        self.apply_runtime_config()?;
        self.sync_lang_mode(true)?;
        Ok(())
    }

    fn is_context_mutable(&self, context: &ITfContext) -> Result<bool, TsfError> {
        expect_error("Failed to query ITfContext status", || {
            let status = unsafe { context.GetStatus()? };
            if status.dwDynamicFlags & TF_SD_READONLY != 0 {
                debug!("key not handled - readonly document");
                return Ok(false);
            }
            let compartment_mgr: ITfCompartmentMgr = context.cast()?;
            unsafe {
                let empty_context =
                    compartment_mgr.GetCompartment(&GUID_COMPARTMENT_EMPTYCONTEXT)?;
                let value = i32::try_from(&empty_context.GetValue()?)?;
                if value == 1 {
                    debug!("key not handled - empty context");
                    return Ok(false);
                }

                let disabled =
                    compartment_mgr.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_DISABLED)?;
                let value = i32::try_from(&disabled.GetValue()?)?;
                if value == 1 {
                    debug!("key not handled - keyboard disabled");
                    return Ok(false);
                }
            }
            Ok(true)
        })
    }

    pub(super) fn on_test_keydown(
        &mut self,
        context: &ITfContext,
        ev: SystemKeyboardEvent,
    ) -> Result<bool> {
        // NB: self.lang_mode might have changed earlier
        self.chewing_editor
            .set_editor_options(|opt| opt.language_mode = self.lang_mode.get().into());

        let is_context_mutable = self.is_context_mutable(context)?;
        let evt = ev.to_keyboard_event(self.keymap);
        let simulate_english_layout = self.cfg.chewing_tsf.simulate_english_layout != 0;
        // Determine shift key state here, this might be our last chance seeing this key.
        if evt.ksym != SYM_LEFTSHIFT
            && evt.ksym != SYM_RIGHTSHIFT
            && evt.is_state_on(KeyState::Shift)
        {
            self.shift_key_state = ShiftKeyState::Consumed;
        }
        debug!(evt:?, shift_key_state:? = self.shift_key_state; "on_test_keydown");

        let mut shift_down = false;
        if (evt.ksym == SYM_LEFTSHIFT || evt.ksym == SYM_RIGHTSHIFT)
            && self.cfg.chewing_tsf.switch_lang_with_shift
            && matches!(self.shift_key_state, ShiftKeyState::Up)
        {
            debug!("shift_key_state = Down");
            self.shift_key_state = ShiftKeyState::Down(Instant::now());
            shift_down = true;
        }
        //
        // Step 1. apply any config changes
        //
        if let Err(error) = self.apply_config_if_changed() {
            error!("unable to load config: {error:#}");
        }
        //
        // Step 2. handle any mode change related keydown
        //
        // Ignore all keys if keyboard is closed
        if self.lang_mode.get().is_disabled() {
            return Ok(false);
        }
        //
        // Step 2.1 handle switch lang with Shift
        //
        if shift_down {
            return Ok(false);
        }
        //
        // Step 2.2 handle any keybindings
        //
        if self.keybindings.iter().any(|kb| kb.matches(&evt)) {
            return Ok(true);
        }
        //
        // Step 2.3 ignore CapsLock if disabled
        if evt.ksym == SYM_CAPSLOCK && !self.cfg.chewing_tsf.enable_caps_lock {
            return Ok(false);
        }
        //
        // Step 3. ignore key events if the document is readonly or inactive
        //
        if !is_context_mutable {
            return Ok(false);
        }
        //
        // Step 4. ignore key events if they might be shortcut keys
        //
        if evt.is_state_on(KeyState::Alt) {
            // bypass IME. This might be a shortcut key used in the application
            debug!("key not handled - Alt modifier key was down");
            return Ok(false);
        }
        if evt.is_state_on(KeyState::Control) {
            // bypass IME. This might be a shortcut key used in the application
            if self.is_composing() && evt.ksym.is_digit() {
                // need to handle userphrase
                return Ok(true);
            } else if evt.is_state_on(KeyState::Shift)
                && self.cfg.chewing_tsf.easy_symbols_with_shift_ctrl
            {
                // need to handle easy symbol input
                return Ok(true);
            } else {
                debug!("key not handled - Ctrl modifier key was down");
                return Ok(false);
            }
        }
        if self.cfg.chewing_tsf.enable_caps_lock
            && !self.cfg.chewing_tsf.lock_chinese_on_caps_lock
            && evt.ksym.is_unicode()
        {
            // need to handle case conversion
            return Ok(true);
        }
        if !self.is_composing() {
            let shape_mode = self.chewing_editor.editor_options().character_form;
            // don't do further handling in pure English + half shape mode
            if self.lang_mode.get() == LanguageMode::English
                && shape_mode == CharacterForm::Halfwidth
                && !simulate_english_layout
            {
                if evt.ksym == SYM_SPACE
                    && evt.is_state_on(KeyState::Shift)
                    && self.cfg.chewing_tsf.enable_fullwidth_toggle_key
                {
                    // need to handle fullwidth mode switch
                    return Ok(true);
                } else {
                    debug!("key not handled - in English mode");
                    return Ok(false);
                }
            }
            // No need to handle VK_SPACE when not composing and not fullshape mode
            // This make the space key available for other shortcuts
            if evt.ksym == SYM_SPACE
                && shape_mode != CharacterForm::Fullwidth
                && !evt.is_state_on(KeyState::Shift)
            {
                return Ok(false);
            }
            if !evt.ksym.is_unicode() {
                debug!("key not handled - key is not printable");
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn handle_expansion(
        &mut self,
        ev: SystemKeyboardEvent,
        key: Keysym,
    ) -> Result<Action, scoped_error::Error> {
        expect_error("Failed to navigate expanded candidates", || {
            let Some(list) = &self.candidate_list else {
                return Ok(Action::Pass);
            };
            // TSF can switch to or from UILess while the same selection is active.
            if !list.has_window() {
                if let Some(mut state) = self.expansion.take()
                    && state.snapshot().is_some()
                {
                    align_page(&mut self.chewing_editor, state.page)?;
                    state.collapse(true);
                    list.show_page(&state)?;
                }
                return Ok(Action::Pass);
            }
            let state = match &mut self.expansion {
                Some(state) => state,
                None => {
                    let editor = &self.chewing_editor;
                    let mut state = Expansion::default();
                    state.observe(
                        editor.all_candidates()?,
                        editor.editor_options().candidates_per_page,
                        editor.current_page_no()?,
                    );
                    self.expansion.insert(state)
                }
            };
            let keys = SEL_KEYS[self.cfg.chewing_tsf.sel_key_type as usize];
            let selection = expanded_index(ev.vk, key, keys);
            let action = state.key(key, ev.repeat, list.current_sel(), selection);
            match action {
                Action::Select(row) => {
                    align_page(&mut self.chewing_editor, state.page)?;
                    self.chewing_editor.select(row)?;
                }
                Action::Collapse { .. } => {
                    align_page(&mut self.chewing_editor, state.page)?;
                    list.show_page(state)?;
                }
                Action::Redraw => list.show_page(state)?,
                Action::Pass | Action::Eat => {}
            }
            Ok(action)
        })
    }

    pub(super) fn on_keydown(
        &mut self,
        context: &ITfContext,
        ev: SystemKeyboardEvent,
    ) -> Result<bool> {
        if !self.on_test_keydown(context, ev)? {
            return Ok(false);
        }
        let expanding =
            expansion_enabled(&self.cfg.chewing_tsf, self.chewing_editor.is_selecting());
        let keymap = if (expanding
            && self
                .candidate_list
                .as_ref()
                .is_some_and(|list| list.has_window()))
            || (self.cfg.chewing_tsf.always_show_candidates
                && !self.chewing_editor.is_selecting()
                && !self.chewing_editor.is_empty())
        {
            preview_keymap(ev.vk, self.keymap)
        } else {
            self.keymap
        };
        let mut evt = ev.to_keyboard_event(keymap);
        debug!(evt:?; "on_keydown");

        if expanding {
            match self.handle_expansion(ev, evt.ksym) {
                Ok(Action::Pass | Action::Collapse { forward: true }) => {}
                Ok(Action::Select(_)) => return self.finish_keydown(context, None),
                Ok(_) => return Ok(true),
                Err(error) => {
                    error!("{}", error.report());
                    self.expansion = None;
                    if let Err(error) = self.update_candidates(context) {
                        error!("{}", error.report());
                        self.hide_candidates();
                    }
                    return Ok(true);
                }
            }
        }

        // Handle keybindings
        // FIXME: refactor this
        let mut text_action = None;
        if let Some(keybinding) = self.keybindings.iter().find(|kb| kb.matches(&evt)) {
            debug!("matched keybinding on action={}", keybinding.action);
            let mut handled = true;
            match keybinding.action.as_str() {
                "toggle_simplified_chinese" => {
                    self.toggle_simp_chinese()?;
                }
                "toggle_hsu_keyboard" => {
                    self.toggle_hsu_keyboard(context)?;
                }
                "text" => {
                    if !self.chewing_editor.is_empty() {
                        self.chewing_editor.commit()?;
                    }
                    text_action = Some(keybinding.param.clone());
                    handled = false;
                }
                act => {
                    if act.starts_with("selecting_") {
                        handled = false;
                    } else {
                        error!("Unsupported keybinding action: {act}");
                    }
                }
            }
            if handled {
                // FIXME: refactor this so candidate list is always updated before return
                if let Err(error) = self.update_candidates(context) {
                    error!("{}", error.report());
                }
                return Ok(true);
            }
        }

        if text_action.is_some() {
            // do nothing, handled later
        } else if self.cfg.chewing_tsf.always_show_candidates
            && let Some(index) = preview_index(&self.chewing_editor, ev.vk, evt)
        {
            if !select_preview_candidate(&mut self.chewing_editor, index) {
                return Ok(true);
            }
        } else if evt.ksym.is_unicode() {
            let mut momentary_english_mode = false;
            let mut upper_case = false;
            if evt.is_state_on(KeyState::Shift) || evt.is_state_on(KeyState::CapsLock) {
                upper_case = true;
            }
            // If shift is pressed, but we don't want to enter full shape symbols, or easy_symbol_input is not enabled
            if evt.is_state_on(KeyState::Shift)
                && matches!(self.lang_mode.get(), TsfLangMode::Chinese)
                && (!self.cfg.chewing_tsf.full_shape_symbols || evt.ksym.is_atoz())
                && !self.cfg.chewing_tsf.easy_symbols_with_shift
                && !(evt.is_state_on(KeyState::Control)
                    && self.cfg.chewing_tsf.easy_symbols_with_shift_ctrl)
            {
                momentary_english_mode = true;
                // First determine the case by Shift
                if !self.cfg.chewing_tsf.upper_case_with_shift {
                    upper_case = false;
                }
                // Then invert it with CapsLock state
                if self.cfg.chewing_tsf.enable_caps_lock
                    && self.cfg.chewing_tsf.lock_chinese_on_caps_lock
                {
                    if !evt.is_state_on(KeyState::CapsLock) {
                        upper_case = !upper_case;
                    }
                } else {
                    if evt.is_state_on(KeyState::CapsLock) {
                        upper_case = !upper_case;
                    }
                }
            }
            evt.ksym = if evt.ksym.is_ascii() {
                let code = evt.ksym.to_unicode();
                if upper_case {
                    Keysym::from(code.to_ascii_uppercase())
                } else {
                    Keysym::from(code.to_ascii_lowercase())
                }
            } else {
                evt.ksym
            };
            // HACK: convert sel_keys key to number key
            if self.chewing_editor.is_selecting() {
                evt = self.map_sel_key(evt);
            }
            if evt.ksym == SYM_SPACE && evt.is_state_on(KeyState::Shift) {
                // TODO: maybe this can be merged back to the default branch?
                self.chewing_editor.process_keyevent(evt);
            } else if self.lang_mode.get() == LanguageMode::English || momentary_english_mode {
                let old_lang_mode = self.chewing_editor.editor_options().language_mode;
                self.chewing_editor
                    .set_editor_options(|opt| opt.language_mode = LanguageMode::English);
                self.chewing_editor.process_keyevent(evt);
                self.chewing_editor
                    .set_editor_options(|opt| opt.language_mode = old_lang_mode);
            } else {
                self.chewing_editor.process_keyevent(evt);
            }
        } else {
            let mut key_handled = false;
            if self.cfg.chewing_tsf.cursor_cand_list
                && (!self.cfg.chewing_tsf.always_show_candidates
                    || self.chewing_editor.is_selecting())
                && let Some(candidate_list) = &self.candidate_list
            {
                match candidate_list.filter_key_event(evt.ksym) {
                    FilterKeyResult::HandledCommit => {
                        let sel_key = candidate_list.current_sel();
                        self.chewing_editor.select(sel_key)?;
                        key_handled = true;
                    }
                    FilterKeyResult::Handled => {
                        candidate_list.show();
                        return Ok(true);
                    }
                    FilterKeyResult::NotHandled => {
                        // do nothing
                    }
                }
                if let Some(keybinding) = self.keybindings.iter().find(|kb| kb.matches(&evt)) {
                    debug!("matched keybinding on action={}", keybinding.action);
                    match keybinding.action.as_str() {
                        "selecting_unlearn_phrase" => {
                            if self.chewing_editor.is_selecting() {
                                if self.cfg.chewing_tsf.cursor_cand_list
                                    && let Some(candidate_list) = &self.candidate_list
                                {
                                    let phrase = candidate_list.current_phrase();
                                    let phrase_len = phrase.chars().count();
                                    // TODO: expose begin and end from selector
                                    let cursor = if self.cfg.chewing_tsf.phrase_choice_rearward {
                                        self.chewing_editor.cursor().saturating_sub(phrase_len - 1)
                                    } else {
                                        self.chewing_editor.cursor()
                                    };
                                    let syllables: Vec<Syllable> = self
                                        .chewing_editor
                                        .symbols()
                                        .iter()
                                        .skip(cursor)
                                        .take(phrase_len)
                                        .map_while(|s| s.to_syllable())
                                        .collect();
                                    if syllables.len() == phrase_len {
                                        if let Err(error) =
                                            self.chewing_editor.unlearn_phrase(&syllables, &phrase)
                                        {
                                            error!("failed to unlearn phrase: {error}");
                                        }
                                        if let Err(error) = self.update_candidates(context) {
                                            error!("{}", error.report());
                                        }
                                        // TODO: move this to editor
                                        self.show_message(
                                            context,
                                            &format!("刪除：{phrase}").into(),
                                            Duration::from_millis(500),
                                        )?;
                                        key_handled = true;
                                    }
                                }
                            }
                        }
                        act => {
                            error!("Unsupported keybinding action: {act}");
                        }
                    }
                }
            }

            if !key_handled {
                self.chewing_editor.process_keyevent(evt);
            }
        }

        self.finish_keydown(context, text_action)
    }

    fn finish_keydown(
        &mut self,
        context: &ITfContext,
        text_action: Option<String>,
    ) -> Result<bool> {
        // start_selecting() in the preview overwrites the last key behavior.
        let last_behavior = self.chewing_editor.last_key_behavior();

        // Handle UI display before early return
        if let Err(error) = self.update_candidates(context) {
            error!("{}", error.report());
        }
        if !self.chewing_editor.notification().is_empty() {
            let msg = HSTRING::from(self.chewing_editor.notification());
            self.show_message(context, &msg, Duration::from_millis(500))?;
        }
        debug!("updated candidates and notifications");

        if last_behavior == EditorKeyBehavior::Ignore {
            debug!("early return - chewing ignored key");
            return Ok(false);
        }

        if last_behavior == EditorKeyBehavior::Bell {
            if self.cfg.chewing_tsf.beep_on_error {
                let _ = unsafe { MessageBeep(MB_ICONWARNING) };
            }
        }

        // Not composing so we can commit the text immediately
        if !self.is_composing()
            && (last_behavior == EditorKeyBehavior::Commit || text_action.is_some())
        {
            let text = self.chewing_editor.display_commit().to_owned();
            self.chewing_editor.ack();
            debug!(text; "commit string");
            self.insert_text(context, &text)?;
            if let Some(param) = text_action {
                self.insert_text(context, &param)?;
            }
            debug!("commit string ok");
            return Ok(true);
        }

        let commit = if last_behavior == EditorKeyBehavior::Commit {
            let mut commit = self.chewing_editor.display_commit().to_owned();
            self.chewing_editor.ack();
            if let Some(param) = text_action {
                commit.push_str(&param);
            }
            commit
        } else {
            String::new()
        };

        self.update_preedit(context, commit)?;

        Ok(true)
    }

    pub(super) fn on_test_keyup(
        &mut self,
        context: &ITfContext,
        ev: SystemKeyboardEvent,
    ) -> Result<bool> {
        if self.lang_mode.get().is_disabled() {
            return Ok(false);
        }
        self.on_keyup(context, ev)
    }

    pub(super) fn on_keyup(
        &mut self,
        context: &ITfContext,
        ev: SystemKeyboardEvent,
    ) -> Result<bool> {
        let evt = ev.to_keyboard_event(self.keymap);
        let last_is_shift = evt.ksym == SYM_LEFTSHIFT || evt.ksym == SYM_RIGHTSHIFT;
        let last_is_capslock = evt.ksym == SYM_CAPSLOCK;

        debug!(last_is_shift, last_is_capslock; "");

        if last_is_shift
            && self.shift_key_state.release().is_some_and(|duration| {
                duration < Duration::from_millis(self.cfg.chewing_tsf.shift_key_sensitivity as u64)
            })
            && self.cfg.chewing_tsf.switch_lang_with_shift
        {
            // TODO: simplify this
            if self.cfg.chewing_tsf.enable_caps_lock {
                // Locked by CapsLock
                let msg = match self.lang_mode.get() {
                    TsfLangMode::English => HSTRING::from("CapsLock 鎖定英數模式"),
                    TsfLangMode::Chinese => HSTRING::from("CapsLock 鎖定中文模式"),
                    _ => HSTRING::from("輸入法關閉中"), // unreachable
                };
                if self.cfg.chewing_tsf.show_notification {
                    self.show_message(context, &msg, Duration::from_millis(500))?;
                }
            } else {
                self.toggle_lang_mode()?;
                let msg = match self.lang_mode.get() {
                    TsfLangMode::English => HSTRING::from("英數模式"),
                    TsfLangMode::Chinese => HSTRING::from("中文模式"),
                    _ => HSTRING::from("輸入法關閉中"), // unreachable
                };
                if self.cfg.chewing_tsf.show_notification {
                    self.show_message(context, &msg, Duration::from_millis(500))?;
                }
            }
        }

        if self.cfg.chewing_tsf.enable_caps_lock && last_is_capslock {
            self.sync_lang_mode(true)?;
            let msg = match self.lang_mode.get() {
                TsfLangMode::English => HSTRING::from("英數模式"),
                TsfLangMode::Chinese => HSTRING::from("中文模式"),
                _ => HSTRING::from("輸入法關閉中"), // unreachable
            };
            if self.cfg.chewing_tsf.show_notification {
                self.show_message(context, &msg, Duration::from_millis(500))?;
            }
        }

        // It is usually harmless to bubble up the keyup event but can be problematic if
        // keyup of a corresponding keydown doesn't match. Shortcut might be stuck, and
        // key repeat might not stop. So we always return `false` and handle keyup in
        // `on_test_keyup`.
        Ok(false)
    }

    fn toggle_keyboard_openclose(&self) {
        self.lang_mode.update(|mode| match mode {
            TsfLangMode::Chinese => TsfLangMode::DisabledChinese,
            TsfLangMode::English => TsfLangMode::DisabledEnglish,
            TsfLangMode::DisabledChinese => TsfLangMode::Chinese,
            TsfLangMode::DisabledEnglish => TsfLangMode::English,
        });
    }

    pub(super) fn on_composition_terminated(
        &mut self,
        ecwrite: u32,
        composition: &ITfComposition,
    ) -> Result<()> {
        unsafe {
            let composition_range = composition
                .GetRange()
                .inspect_err(|_| debug!("failed to get composition range"))?;
            let doc_mgr = self
                .thread_mgr
                .GetFocus()
                .context("failed to get current ITfDocumentMgr")?;
            let context = doc_mgr
                .GetTop()
                .context("failed to get current ITfContext")?;

            // When a composition is interrupted by the application we only need to
            // clear the display attributes. When I tested this, clearing the display attribute
            // is not necessary, but this is what mozc was doing.
            //
            // In pure TSF mode, the composition string is automatically committed on termination.
            // In TSF/IMM32 bridge mode, the bridge sets a default property which we override to
            // have the same commit on unselect behavior. See [`TextService_Impl::Activate`].
            let disp_attr_prop =
                context.GetProperty(&windows::Win32::UI::TextServices::GUID_PROP_ATTRIBUTE)?;
            disp_attr_prop
                .Clear(ecwrite, &composition_range)
                .inspect_err(|_| debug!("failed to clear display attribute"))?;
        }
        self.on_composition_terminated_tail()
    }

    // SAFETY: this method must not cause TSF callback reentrant
    pub(super) fn on_composition_terminated_tail(&mut self) -> Result<()> {
        debug!(has_focus=self.has_focus; "on_composition_terminated_tail");
        if self.candidate_list.is_some() {
            self.hide_candidates();
        }
        let editor = &mut self.chewing_editor;
        if editor.is_selecting() {
            let _ = editor.cancel_selecting();
        }
        editor.clear_syllable_editor();
        editor.clear_composition_editor();
        if let Some(cell) = self.pending_edit.upgrade() {
            debug!("Clear pending edits to avoid double commits");
            cell.replace(None);
        }
        self.pending_edit = Weak::new();
        self.composition.replace(None);
        Ok(())
    }

    pub(super) fn on_compartment_change_ro(&self, guid: &GUID) -> Result<()> {
        debug!(has_focus=self.has_focus; "on_compartment_change_ro");
        if guid == &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE
            && !self.pending_lang_mode_change.take()
            && self.has_focus
        {
            // Compartment change is caused by Ctrl+Space shortcut, starting
            // a sync_lang_mode cycle.
            self.toggle_keyboard_openclose();
            self.sync_lang_mode(false)?;
        }
        Ok(())
    }

    pub(super) fn on_compartment_change(&mut self, guid: &GUID) -> Result<()> {
        debug!(has_focus=self.has_focus; "on_compartment_change");
        if guid == &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE
            && !self.pending_lang_mode_change.take()
            && self.has_focus
        {
            // Compartment change is caused by Ctrl+Space shortcut, starting
            // a sync_lang_mode cycle.
            self.toggle_keyboard_openclose();
            self.sync_lang_mode(false)?;
            if self.is_composing() && self.lang_mode.get().is_disabled() {
                self.chewing_editor.commit()?;
                let commit = self.chewing_editor.display_commit().to_owned();
                self.chewing_editor.ack();
                debug!(commit; "commit string");
                unsafe {
                    let doc_mgr = self
                        .thread_mgr
                        .GetFocus()
                        .context("failed to get current ITfDocumentMgr")?;
                    let context = doc_mgr
                        .GetTop()
                        .context("failed to get current ITfContext")?;
                    self.set_composition_string(&context, &commit, "", vec![], 0)?;
                    self.end_composition(&context);
                }
                debug!("commit string ok");
            }
        }
        Ok(())
    }

    pub(super) fn on_command(&mut self, id: u32, cmd_type: CommandType) {
        if matches!(cmd_type, CommandType::RightClick) {
            if id == ID_MODE_ICON {
                let mut pos = POINT::default();
                let ret = unsafe {
                    let _ = GetCursorPos(&mut pos);
                    TrackPopupMenu(
                        self.popup_menu,
                        TPM_NONOTIFY
                            | TPM_RETURNCMD
                            | TPM_LEFTALIGN
                            | TPM_BOTTOMALIGN
                            | TPM_LEFTBUTTON,
                        pos.x,
                        pos.y,
                        None,
                        GetFocus(),
                        None,
                    )
                };
                if ret.as_bool() {
                    self.on_command(ret.0 as u32, CommandType::Menu);
                } else {
                    let last_error = unsafe { GetLastError() };
                    let hresult = last_error.to_hresult();
                    error!("unable to open popup menu: {}", hresult.message());
                }
            }
        } else {
            match id {
                ID_SWITCH_LANG => {
                    if let Err(error) = self.toggle_lang_mode() {
                        error!("unable to toggle lang mode: {error}");
                    }
                }
                ID_SWITCH_SHAPE => {
                    if let Err(error) = self.toggle_shape_mode() {
                        error!("unable to toggle shape mode: {error}");
                    }
                }
                ID_MODE_ICON => {
                    if let Err(error) = self.toggle_lang_mode() {
                        error!("unable to toggle lang mode: {error}");
                    }
                }
                ID_HASHED => open_url("chewing-editor://open"),
                ID_CONFIG => open_url("chewing-preferences://config"),
                ID_OUTPUT_SIMP_CHINESE => {
                    if let Err(error) = self.toggle_simp_chinese() {
                        error!("unable to toggle simplified chinese: {error}");
                    }
                }
                ID_CHECK_NEW_VER => open_url(&self.cfg.chewing_tsf.update_info_url),
                ID_ABOUT => open_url("chewing-preferences://about"),
                ID_WEBSITE => open_url("https://chewing.im/"),
                ID_GROUP => open_url("https://groups.google.com/group/chewing-devel"),
                ID_BUGREPORT => open_url("https://codeberg.org/chewing/windows-chewing-tsf/issues"),
                ID_DICT_BUGREPORT => {
                    open_url("https://codeberg.org/chewing/libchewing-data/issues")
                }
                ID_MOEDICT => open_url("https://www.moedict.tw/"),
                ID_DICT => open_url("https://dict.revised.moe.edu.tw/"),
                ID_SIMPDICT => open_url("https://dict.concised.moe.edu.tw/"),
                ID_LITTLEDICT => open_url("https://dict.mini.moe.edu.tw/"),
                ID_PROVERBDICT => open_url("https://dict.idioms.moe.edu.tw/"),
                ID_CHEWING_HELP => open_url("https://chewing.im/features.html"),
                _ => {}
            }
        }
    }

    fn update_preedit(&mut self, context: &ITfContext, commit: String) -> Result<()> {
        let mut composition_buf = String::new();
        let mut segments = vec![];
        let cursor = self.chewing_editor.cursor();
        let bopomofo = self.chewing_editor.syllable_buffer_display();
        let bopomofo_len = bopomofo.chars().count();
        let mut need_push_bopomofo = !bopomofo.is_empty();

        for it in self.chewing_editor.intervals() {
            if (it.start <= cursor && it.end >= cursor) && need_push_bopomofo {
                // Bopomofo splits the segment
                let head_len = cursor - it.start;
                composition_buf.extend(it.text.chars().take(head_len));
                composition_buf.push_str(&bopomofo);
                composition_buf.extend(it.text.chars().skip(head_len));
                if cursor == it.start {
                    segments.push((cursor, cursor + bopomofo_len));
                    segments.push((it.start + bopomofo_len, it.end + bopomofo_len));
                } else if cursor == it.end {
                    segments.push((it.start, it.end));
                    segments.push((cursor, cursor + bopomofo_len));
                } else {
                    segments.push((it.start, cursor));
                    segments.push((cursor, cursor + bopomofo_len));
                    segments.push((cursor + bopomofo_len, it.end));
                }
                need_push_bopomofo = false;
            } else {
                composition_buf.push_str(&it.text);
                if it.start > cursor && !bopomofo.is_empty() {
                    segments.push((it.start + bopomofo_len, it.end + bopomofo_len));
                } else {
                    segments.push((it.start, it.end));
                }
            }
        }
        if need_push_bopomofo {
            segments.push((0, bopomofo_len));
            composition_buf.push_str(&bopomofo);
        }

        // has something in composition buffer
        if !composition_buf.is_empty() {
            self.set_composition_string(context, &commit, &composition_buf, segments, cursor)?;
        } else {
            // nothing left in composition buffer, terminate composition status
            if self.is_composing() {
                self.set_composition_string(context, &commit, "", vec![], 0)?;
            }
            // We also need to make sure that the candidate window is not
            // currently shown. When typing symbols with ` key, it's possible
            // that the composition string empty, while the candidate window is
            // shown. We should not terminate the composition in this case.
            if self.candidate_list.is_none() {
                self.end_composition(context);
            }
        }
        Ok(())
    }

    fn insert_text(&self, context: &ITfContext, text: &str) -> Result<()> {
        debug!(text; "going to request immediate text insertion");
        let htext = text.into();
        let session = InsertText::new(context.clone(), htext).into_object();
        request_edit_session(
            context,
            self.tid,
            session.as_interface(),
            TF_ES_ASYNC | TF_ES_READWRITE,
        );
        Ok(())
    }

    fn end_composition(&mut self, context: &ITfContext) {
        // Transfer the ownership of this composition to the EndComposition edit session.
        let composition = mem::replace(&mut self.composition, Rc::new(RefCell::new(None)));
        self.pending_edit = Weak::new();
        let session = EndComposition::new(context.clone(), composition).into_object();
        request_edit_session(
            context,
            self.tid,
            session.as_interface(),
            TF_ES_ASYNC | TF_ES_READWRITE,
        );
    }

    fn set_composition_string(
        &mut self,
        context: &ITfContext,
        commit: &str,
        preedit: &str,
        segments: Vec<(usize, usize)>,
        cursor: usize,
    ) -> Result<()> {
        debug!(commit, preedit; "set composition string");
        let commit = if self.output_simp_chinese {
            zhconv(commit, Variant::ZhHans).into()
        } else {
            commit.into()
        };
        let preedit = if self.output_simp_chinese {
            zhconv(preedit, Variant::ZhHans).into()
        } else {
            preedit.into()
        };
        if let Some(cell) = self.pending_edit.upgrade() {
            debug!(cursor, preedit:%; "Reuse existing edit session");
            cell.replace(Some(CompositionString {
                commit,
                preedit,
                segments,
                cursor,
            }));
        } else {
            let pending = Rc::new(RefCell::new(Some(CompositionString {
                commit,
                preedit,
                segments,
                cursor,
            })));
            let session = SetCompositionString::new(
                context.clone(),
                self.composition.clone(),
                self.composition_sink.clone(),
                self.input_da_atom.clone(),
                pending.clone(),
            )
            .into_object();
            self.pending_edit = Rc::downgrade(&pending);
            request_edit_session(
                context,
                self.tid,
                session.as_interface(),
                TF_ES_ASYNC | TF_ES_READWRITE,
            );
        }
        Ok(())
    }

    fn get_selection_rect(&self, context: &ITfContext) -> Result<RECT> {
        let session = SelectionRect::new(context.clone()).into_object();
        // Both the request and the synchronous edit session have an HRESULT.
        unsafe {
            context
                .RequestEditSession(self.tid, session.as_interface(), TF_ES_SYNC | TF_ES_READ)?
                .ok()?;
        }
        let rect = session.rect();
        if rect == RECT::default() {
            bail!("No text extent for the current selection");
        }
        Ok(rect)
    }

    fn show_message(
        &mut self,
        context: &ITfContext,
        text: &HSTRING,
        dur: Duration,
    ) -> Result<(), scoped_error::Error> {
        expect_error("Failed to show message", || {
            let hwnd = unsafe {
                let view = context.GetActiveView()?;
                // UILess console may not have valid HWND
                view.GetWnd().unwrap_or_default()
            };
            let notification = Notification::new(hwnd, self.thread_mgr.clone())?;
            notification.set_model(NotificationModel {
                text: text.clone(),
                font_family: HSTRING::from(&self.cfg.chewing_tsf.font_family),
                font_size: self.cfg.chewing_tsf.font_size as f32,
                fg_color: color_s(&self.cfg.chewing_tsf.notify_fg_color),
                bg_color: color_s(&self.cfg.chewing_tsf.notify_bg_color),
                border_color: color_s(&self.cfg.chewing_tsf.notify_border_color),
            });
            if let Ok(rect) = self.get_selection_rect(context) {
                notification.set_position(rect.left + 50, rect.bottom + 50);
                // HACK set position again to use correct DPI setting
                notification.set_position(rect.left + 50, rect.bottom + 50);
            }
            notification.show();
            notification.set_timer(dur);
            self.notification = Some(notification);
            Ok(())
        })
    }

    fn hide_message(&mut self) {
        if let Some(notification) = self.notification.take() {
            notification.set_timer(Duration::ZERO);
            notification.end_ui_element();
        }
    }

    fn update_candidates(&mut self, context: &ITfContext) -> Result<(), scoped_error::Error> {
        expect_error("Failed to refresh candidate window", || {
            let editor = &mut self.chewing_editor;
            let selecting = editor.is_selecting();
            if !selecting {
                self.expansion = None;
            }
            let preview = if selecting {
                None
            } else {
                if !self.cfg.chewing_tsf.always_show_candidates || editor.is_empty() {
                    self.hide_candidates();
                    return Ok(());
                }
                if editor.entering_syllable() {
                    return Ok(());
                }
                if editor.editor_options().candidates_per_page == 0 {
                    self.hide_candidates();
                    return Ok(());
                }
                let page = match CandidatePage::preview(editor) {
                    Ok(page) => page,
                    Err(error) => {
                        error!("Failed to preview candidates: {error}");
                        self.hide_candidates();
                        return Ok(());
                    }
                };
                if page.items.is_empty() {
                    self.hide_candidates();
                    return Ok(());
                }
                Some(page)
            };
            if self.candidate_list.is_none() {
                let view = unsafe { context.GetActiveView()? };
                // UILess console may not have valid HWND
                let hwnd = unsafe { view.GetWnd().unwrap_or_default() };
                let candidate_list = CandidateList::new(hwnd, self.thread_mgr.clone())?;
                self.candidate_list = Some(candidate_list);
            }

            let editor = &self.chewing_editor;
            if let Some(candidate_list) = &self.candidate_list {
                let cfg = &self.cfg.chewing_tsf;
                let sel_keys = SEL_KEYS[cfg.sel_key_type as usize];
                let n = editor.editor_options().candidates_per_page;
                let page = match preview {
                    Some(page) => page,
                    None => CandidatePage::read(editor)?,
                };
                if page.total_page == 0 {
                    if selecting {
                        self.chewing_editor.cancel_selecting()?;
                    }
                    self.hide_candidates();
                    return Ok(());
                }
                if expansion_enabled(cfg, selecting) && candidate_list.has_window() {
                    match editor.all_candidates() {
                        Ok(items) => self
                            .expansion
                            .get_or_insert_with(Expansion::default)
                            .observe(items, n, page.current_page as usize - 1),
                        Err(error) => {
                            error!("Failed to read expanded candidates: {error}");
                            self.expansion = None;
                        }
                    }
                } else {
                    self.expansion = None;
                }
                candidate_list.set_model(Model {
                    columns: None,
                    items: page.items,
                    selkeys: sel_keys.chars().take(n).map(|k| k as u16).collect(),
                    cand_per_row: cfg.cand_per_row as u32,
                    total_page: page.total_page,
                    current_page: page.current_page,
                    font_family: HSTRING::from(&cfg.font_family),
                    font_size: cfg.font_size as f32,
                    fg_color: color_s(&cfg.font_fg_color),
                    bg_color: color_s(&cfg.font_bg_color),
                    highlight_fg_color: color_s(&cfg.font_highlight_fg_color),
                    highlight_bg_color: color_s(&cfg.font_highlight_bg_color),
                    border_color: color_s(&cfg.cand_list_border_color),
                    selkey_color: color_s(&cfg.font_number_fg_color),
                    selecting,
                    image_dir: (cfg.show_panel_image
                        && cfg.cand_per_row == 1
                        && (1..=9).contains(&n))
                    .then(|| cfg.panel_image_dir.clone()),
                    panel_backdrop: cfg.panel_backdrop.clone(),
                    use_cursor: selecting && cfg.cursor_cand_list,
                    current_sel: 0,
                });

                if let Ok(rect) = self.get_selection_rect(context) {
                    candidate_list.set_position(rect);
                    // HACK set position again to use correct DPI setting
                    candidate_list.set_position(rect);
                } else {
                    candidate_list.reposition();
                }
                candidate_list.show();
            }

            Ok(())
        })
    }

    fn hide_candidates(&mut self) {
        self.expansion = None;
        if let Some(candidate_list) = self.candidate_list.take() {
            candidate_list.hide();
            candidate_list.end_ui_element();
        }
    }

    fn toggle_simp_chinese(&mut self) -> Result<()> {
        self.output_simp_chinese = !self.output_simp_chinese;
        debug!(
            "toggle output simplified chinese: {}",
            self.output_simp_chinese
        );
        let check_flag = if self.output_simp_chinese {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        };
        unsafe {
            CheckMenuItem(self.popup_menu, ID_OUTPUT_SIMP_CHINESE, check_flag.0);
        }
        self.update_lang_buttons()?;
        Ok(())
    }

    fn toggle_shape_mode(&mut self) -> Result<()> {
        self.chewing_editor.set_editor_options(|opt| {
            opt.character_form = match opt.character_form {
                CharacterForm::Fullwidth => CharacterForm::Halfwidth,
                CharacterForm::Halfwidth => CharacterForm::Fullwidth,
            }
        });
        let check_flag = match self.chewing_editor.editor_options().character_form {
            CharacterForm::Fullwidth => MF_CHECKED,
            CharacterForm::Halfwidth => MF_UNCHECKED,
        };
        unsafe {
            CheckMenuItem(self.popup_menu, ID_SWITCH_SHAPE, check_flag.0);
        }
        self.update_lang_buttons()?;

        Ok(())
    }

    fn toggle_hsu_keyboard(&mut self, context: &ITfContext) -> Result<()> {
        if self.kbtype == KeyboardLayoutCompat::Hsu {
            self.kbtype = KeyboardLayoutCompat::Default;
            self.keymap = keymap_from_kbtype(self.kbtype);
            self.chewing_editor
                .set_syllable_editor(syl_editor_from_kbtype(KeyboardLayoutCompat::Default));
            self.show_message(
                context,
                &HSTRING::from("標準鍵盤"),
                Duration::from_millis(500),
            )?;
        } else {
            self.kbtype = KeyboardLayoutCompat::Hsu;
            self.keymap = keymap_from_kbtype(self.kbtype);
            self.chewing_editor
                .set_syllable_editor(syl_editor_from_kbtype(KeyboardLayoutCompat::Hsu));
            self.show_message(
                context,
                &HSTRING::from("許氏鍵盤"),
                Duration::from_millis(500),
            )?;
        }
        Ok(())
    }

    fn sync_lang_mode(&self, internal: bool) -> Result<()> {
        debug!("set pending_lang_mode_change to {internal}");
        self.pending_lang_mode_change.set(internal);
        if !self.lang_mode.get().is_disabled() {
            let cfg = &self.cfg.chewing_tsf;
            let evt = SystemKeyboardEvent::default().to_keyboard_event(self.keymap);
            if cfg.enable_caps_lock {
                let (locked_mode, unlocked_mode) = if cfg.lock_chinese_on_caps_lock {
                    (TsfLangMode::Chinese, TsfLangMode::English)
                } else {
                    (TsfLangMode::English, TsfLangMode::Chinese)
                };
                if evt.is_state_on(KeyState::CapsLock) {
                    self.lang_mode.set(locked_mode);
                } else {
                    self.lang_mode.set(unlocked_mode);
                }
            }
        }
        debug!("new lang_mode={:?}", self.lang_mode.get());
        self.update_lang_buttons()?;

        Ok(())
    }

    pub(crate) fn should_sync_keyboard_openclose(&self) -> bool {
        self.cfg.chewing_tsf.sync_lang_mode_openclose
    }

    fn init_openclose(&self, tid: u32) -> Result<()> {
        let compartment_mgr: ITfCompartmentMgr = self.thread_mgr.cast()?;
        unsafe {
            let compartment =
                compartment_mgr.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)?;
            let _ = compartment.GetValue()?;
            let _ = compartment.SetValue(tid, &1i32.into());
        }
        Ok(())
    }

    fn toggle_lang_mode(&mut self) -> Result<()> {
        let prev = self.lang_mode.get();
        self.lang_mode.update(|v| match v {
            TsfLangMode::English => TsfLangMode::Chinese,
            TsfLangMode::Chinese => TsfLangMode::English,
            TsfLangMode::DisabledEnglish => TsfLangMode::DisabledChinese,
            TsfLangMode::DisabledChinese => TsfLangMode::DisabledEnglish,
        });
        self.sync_lang_mode(true)?;

        if prev != self.lang_mode.get() {
            unsafe {
                let doc_mgr = self
                    .thread_mgr
                    .GetFocus()
                    .context("failed to get current ITfDocumentMgr")?;
                let context = doc_mgr
                    .GetTop()
                    .context("failed to get current ITfContext")?;
                self.chewing_editor.clear_syllable_editor();
                self.update_preedit(&context, String::new())?;
            }
        }

        Ok(())
    }

    fn get_lang_icon(&self) -> HICON {
        let icons = match (self.lang_mode.get(), self.output_simp_chinese) {
            (TsfLangMode::Chinese, true) => self.lang_icons.sc,
            (TsfLangMode::Chinese, false) => self.lang_icons.tc,
            _ => self.lang_icons.en,
        };
        let show_dot = !self.cfg.chewing_tsf.update_info_url.is_empty();
        match (ThemeDetector::detect_theme(), show_dot) {
            (WindowsTheme::Light | WindowsTheme::Unknown, true) => icons.light_dot,
            (WindowsTheme::Light | WindowsTheme::Unknown, false) => icons.light,
            (WindowsTheme::Dark, true) => icons.dark_dot,
            (WindowsTheme::Dark, false) => icons.dark,
        }
    }

    fn is_composing(&self) -> bool {
        // when candidate window is shown we are composing even without a composition
        self.composition.borrow().is_some() || self.candidate_list.is_some()
    }

    fn init_chewing_context(&mut self) -> Result<()> {
        self.apply_init_config()?;
        self.sync_lang_mode(true)?;
        Ok(())
    }

    fn build_editor_from_cfg(cfg: &ChewingTsfConfig) -> Result<Editor> {
        // Recreate editor to load latest user files
        let mut editor = Editor::chewing(None, None)?;
        editor.set_editor_options(|opt| {
            opt.easy_symbol_input = cfg.easy_symbols_with_shift || cfg.easy_symbols_with_shift_ctrl;
            // NB: Historically the config was inverted
            opt.user_phrase_add_dir = if cfg.add_phrase_forward {
                UserPhraseAddDirection::Backward
            } else {
                UserPhraseAddDirection::Forward
            };
            opt.phrase_choice_rearward = cfg.phrase_choice_rearward;
            opt.auto_shift_cursor = cfg.advance_after_selection;
            opt.auto_wrap_cursor = cfg.auto_wrap_cursor;
            opt.keep_invalid_zhuyin = cfg.keep_invalid_zhuyin;
            opt.candidates_per_page = cfg.cand_per_page as usize;
            opt.esc_clear_all_buffer = cfg.esc_clean_all_buf;
            opt.space_is_select_key = cfg.show_cand_with_space_key;
            opt.cycle_first_n_selects = cfg.cycle_first_n_selects.max(0) as usize;
            opt.disable_auto_learn_phrase = !cfg.enable_auto_learn;
            opt.auto_learn_user_history = cfg.auto_learn_user_history;
            opt.auto_learn_new_words = cfg.auto_learn_new_words;
            opt.enable_fullwidth_toggle_key = cfg.enable_fullwidth_toggle_key;
            opt.sort_candidates_by_frequency = cfg.sort_candidates_by_frequency;
            opt.conversion_engine = match cfg.conv_engine {
                0 => ConversionEngineKind::SimpleEngine,
                2 => ConversionEngineKind::FuzzyChewingEngine,
                _ => ConversionEngineKind::ChewingEngine,
            };
        });
        let kbtype = KeyboardLayoutCompat::try_from(cfg.keyboard_layout as u8)
            .unwrap_or(KeyboardLayoutCompat::Default);
        editor.set_syllable_editor(syl_editor_from_kbtype(kbtype));
        Ok(editor)
    }

    fn apply_config_if_changed(&mut self) -> Result<()> {
        let preview_enabled = self.cfg.chewing_tsf.always_show_candidates;
        if self.cfg.reload_if_needed()? {
            if preview_enabled
                && !self.cfg.chewing_tsf.always_show_candidates
                && !self.chewing_editor.is_selecting()
            {
                self.hide_candidates();
            }
            self.apply_runtime_config()?;
        }
        Ok(())
    }

    /// Initializes the config to the user default
    fn apply_init_config(&mut self) -> Result<()> {
        let cfg = &self.cfg.chewing_tsf;
        self.output_simp_chinese = cfg.output_simp_chinese;
        let check_flag = if self.output_simp_chinese {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        };
        unsafe {
            CheckMenuItem(self.popup_menu, ID_OUTPUT_SIMP_CHINESE, check_flag.0);
        }
        self.chewing_editor.set_editor_options(|opt| {
            if self.cfg.chewing_tsf.default_full_space {
                opt.character_form = CharacterForm::Fullwidth;
            }
            opt.auto_commit_threshold = 50;
        });

        self.lang_mode.set(if self.cfg.chewing_tsf.default_english {
            TsfLangMode::English
        } else {
            TsfLangMode::Chinese
        });
        self.apply_runtime_config()?;
        Ok(())
    }

    /// Applys config changes that should be effective at runtime
    fn apply_runtime_config(&mut self) -> Result<()> {
        let cfg = &self.cfg.chewing_tsf;
        self.kbtype = KeyboardLayoutCompat::try_from(cfg.keyboard_layout as u8)
            .unwrap_or(KeyboardLayoutCompat::Default);
        self.keymap = keymap_from_kbtype(self.kbtype);
        if cfg.simulate_english_layout != 0 {
            let sim = SimulatedKeyboard::from(cfg.simulate_english_layout);
            self.keymap = sim.into();
        }
        self.chewing_editor = Self::build_editor_from_cfg(cfg)?;
        self.expansion = None;
        let _ = self.update_lang_buttons();
        let keybindings = cfg
            .keybind
            .iter()
            .filter_map(|kb| Keybinding::try_from(kb).ok())
            .collect();
        self.keybindings = keybindings;
        Ok(())
    }

    fn update_lang_buttons(&self) -> Result<()> {
        let icon = self.get_lang_icon();
        self.switch_lang_button.set_icon(icon)?;
        self.ime_mode_button.set_icon(icon)?;
        let _ = self
            .ime_mode_button
            .set_enabled(!self.lang_mode.get().is_disabled());
        // TODO extract shape mode change to dedicated method
        let shape_mode = self.chewing_editor.editor_options().character_form;
        let icon = if shape_mode == CharacterForm::Fullwidth {
            self.lang_icons.full_shape
        } else {
            self.lang_icons.half_shape
        };
        self.switch_shape_button.set_icon(icon)?;

        unsafe {
            CheckMenuItem(
                self.popup_menu,
                ID_SWITCH_SHAPE,
                if shape_mode == CharacterForm::Fullwidth {
                    MF_CHECKED.0
                } else {
                    MF_UNCHECKED.0
                },
            );
        }
        unsafe {
            let _ = EnableMenuItem(
                self.popup_menu,
                ID_CHECK_NEW_VER,
                match self.cfg.chewing_tsf.update_info_url.as_str() {
                    "" => MF_GRAYED,
                    _ => MF_ENABLED,
                },
            );
        }
        Ok(())
    }

    fn map_sel_key(&self, mut evt: KeyboardEvent) -> KeyboardEvent {
        if let Some(idx) = SEL_KEYS[self.cfg.chewing_tsf.sel_key_type as usize]
            .chars()
            .position(|it| it == evt.ksym.to_unicode())
        {
            match idx {
                0..9 => {
                    evt.code = Keycode(keycode::KEY_1.0 + idx as u8);
                    evt.ksym = Keysym(keysym::SYM_1.0 + idx as u32);
                }
                _ => {
                    evt.code = keycode::KEY_0;
                    evt.ksym = keysym::SYM_0;
                }
            }
        };
        evt
    }
}

/// Reentrant prone operations can only be done via this type to ensure
/// we don't hold mutable borrow while performing reentrant operations.
pub(crate) struct ReentrantOps<'a> {
    tip: Ref<'a, Option<ChewingTextService>>,
}

impl<'a> ReentrantOps<'a> {
    pub(crate) fn from_ref(
        cell: &'a RefCell<Option<ChewingTextService>>,
        tip_ref: Ref<'a, Option<ChewingTextService>>,
    ) -> ReentrantOps<'a> {
        let _ = cell;
        ReentrantOps { tip: tip_ref }
    }
    pub(crate) fn from_mut(
        cell: &'a RefCell<Option<ChewingTextService>>,
        tip_mut: RefMut<'_, Option<ChewingTextService>>,
    ) -> ReentrantOps<'a> {
        // Drop the only mutabble reference so we can create an immutable one
        drop(tip_mut);
        ReentrantOps { tip: cell.borrow() }
    }

    pub(crate) fn sync_keyboard_openclose(&self, force: bool) -> Result<()> {
        let Some(tip) = self.tip.as_ref() else {
            bail!("chewing_tip is not initialized");
        };
        debug!(force, pending_lang_mode_change=tip.pending_lang_mode_change.get(); "sync_keyboard_openclose");
        if !force && !tip.pending_lang_mode_change.get() {
            return Ok(());
        }
        if !tip.cfg.chewing_tsf.sync_lang_mode_openclose {
            // sync openclose is disabled by default
            tip.pending_lang_mode_change.set(false);
            return Ok(());
        }
        let compartment_mgr: ITfCompartmentMgr = tip.thread_mgr.cast()?;
        unsafe {
            let compartment =
                compartment_mgr.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_OPENCLOSE)?;
            let openclose: i32 = match tip.lang_mode.get() {
                TsfLangMode::Chinese => 1,
                TsfLangMode::English => 0,
                _ => 0,
            };
            // NB: recursively call this inside compartment callback will fail
            let _ = compartment.SetValue(tip.tid, &openclose.into());
        }

        Ok(())
    }
}

fn syl_editor_from_kbtype(kbtype: KeyboardLayoutCompat) -> Box<dyn SyllableEditor> {
    use zhuyin_layout::*;
    match kbtype {
        KeyboardLayoutCompat::Default => Box::new(Standard::new()),
        KeyboardLayoutCompat::Hsu => Box::new(Hsu::new()),
        KeyboardLayoutCompat::Ibm => Box::new(Ibm::new()),
        KeyboardLayoutCompat::GinYieh => Box::new(GinYieh::new()),
        KeyboardLayoutCompat::Et => Box::new(Et::new()),
        KeyboardLayoutCompat::Et26 => Box::new(Et26::new()),
        KeyboardLayoutCompat::Dvorak => Box::new(Standard::new()),
        KeyboardLayoutCompat::DvorakHsu => Box::new(Hsu::new()),
        KeyboardLayoutCompat::DachenCp26 => Box::new(DaiChien26::new()),
        KeyboardLayoutCompat::HanyuPinyin => Box::new(Pinyin::hanyu()),
        KeyboardLayoutCompat::ThlPinyin => Box::new(Pinyin::thl()),
        KeyboardLayoutCompat::Mps2Pinyin => Box::new(Pinyin::mps2()),
        KeyboardLayoutCompat::Carpalx
        | KeyboardLayoutCompat::ColemakDhAnsi
        | KeyboardLayoutCompat::ColemakDhOrth
        | KeyboardLayoutCompat::Workman
        | KeyboardLayoutCompat::Colemak => Box::new(Standard::new()),
    }
}

fn keymap_from_kbtype(kbtype: KeyboardLayoutCompat) -> KeymapOp {
    match kbtype {
        KeyboardLayoutCompat::Dvorak => KeymapOp::Ksym(&INVERTED_DVORAK_MAP),
        KeyboardLayoutCompat::DvorakHsu => KeymapOp::Ksym(&DVORAK_MAP),
        KeyboardLayoutCompat::Carpalx => KeymapOp::Ksym(&INVERTED_QGMLWY_MAP),
        KeyboardLayoutCompat::ColemakDhAnsi => KeymapOp::Ksym(&INVERTED_COLEMAK_DH_ANSI_MAP),
        KeyboardLayoutCompat::ColemakDhOrth => KeymapOp::Ksym(&INVERTED_COLEMAK_DH_ORTH_MAP),
        KeyboardLayoutCompat::Workman => KeymapOp::Ksym(&INVERTED_WORKMAN_MAP),
        KeyboardLayoutCompat::Colemak => KeymapOp::Ksym(&INVERTED_COLEMAK_MAP),
        _ => KeymapOp::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chewing::editor::EditorBuilder;
    use chewing::input::keymap::{QWERTY_MAP, map_ascii};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        VK_LEFT, VK_NUMLOCK, VK_NUMPAD0, VK_NUMPAD2, VK_RIGHT,
    };

    fn composing() -> Editor {
        let mut editor = EditorBuilder::new().build();
        let ce: Syllable = "ㄘㄜˋ".parse().unwrap();
        for word in ["測", "冊", "側"] {
            editor.learn_phrase(&[ce], word).unwrap();
        }
        editor.learn_phrase(&[ce, ce], "測測").unwrap();
        editor.set_editor_options(|opt| opt.candidates_per_page = 2);
        for key in b"hk4" {
            editor.process_keyevent(map_ascii(&QWERTY_MAP, *key));
        }
        assert_eq!(editor.len(), 1);
        editor
    }

    fn press(editor: &mut Editor, sym: Keysym) {
        editor.process_keyevent(KeyboardEvent::builder().ksym(sym).build());
    }

    #[test]
    fn preview_matches_down_without_moving_the_cursor() {
        for rearward in [false, true] {
            let mut editor = composing();
            editor.set_editor_options(|opt| opt.phrase_choice_rearward = rearward);
            for key in b"hk4" {
                editor.process_keyevent(map_ascii(&QWERTY_MAP, *key));
            }
            for (key, cursor) in [
                (keysym::SYM_END, 2),
                (keysym::SYM_LEFT, 1),
                (keysym::SYM_RIGHT, 2),
            ] {
                press(&mut editor, key);
                assert_eq!(editor.cursor(), cursor);
                let before = (editor.symbols().to_vec(), editor.cursor(), editor.display());
                let page = CandidatePage::preview(&mut editor).unwrap();
                assert!(!editor.is_selecting());
                assert_eq!(
                    (editor.symbols().to_vec(), editor.cursor(), editor.display()),
                    before
                );
                press(&mut editor, keysym::SYM_DOWN);
                assert_eq!(page.total_page as usize, editor.total_page().unwrap());
                let mut expected = editor.paginated_candidates().unwrap();
                expected.truncate(2);
                assert_eq!(page.items, expected);
                editor.cancel_selecting().unwrap();
            }
        }
    }

    #[test]
    fn preview_selection_stays_on_page_and_does_not_commit() {
        let mut editor = composing();
        let page = CandidatePage::preview(&mut editor).unwrap();
        assert_eq!(page.total_page, 2);
        let before = (editor.cursor(), editor.display());
        assert!(!select_preview_candidate(&mut editor, 2));
        assert!(!editor.is_selecting());
        assert_eq!((editor.cursor(), editor.display()), before);
        editor.set_editor_options(|opt| opt.candidates_per_page = 9);
        assert!(!select_preview_candidate(&mut editor, 3));
        assert!(!editor.is_selecting());
        assert_eq!((editor.cursor(), editor.display()), before);
        assert!(select_preview_candidate(&mut editor, 1));
        assert!(!editor.is_selecting());
        assert_eq!(editor.display(), page.items[1]);
        assert!(editor.display_commit().is_empty());
        press(&mut editor, keysym::SYM_RETURN);
        assert_eq!(editor.display_commit(), page.items[1]);
        assert!(editor.is_empty());
    }

    #[test]
    fn keypad_shortcut_only_applies_to_completed_input() {
        let mut editor = EditorBuilder::new().build();
        let kp2 = KeyboardEvent::builder()
            .code(keycode::KEY_KP2)
            .ksym(keysym::SYM_KP2)
            .num_lock_if(true)
            .build();
        assert!(CandidatePage::preview(&mut editor).is_err());
        assert!(!editor.is_selecting());
        assert_eq!(preview_index(&editor, VK_NUMPAD2.0, kp2), None);
        let mut editor = composing();
        assert_eq!(preview_index(&editor, VK_NUMPAD2.0, kp2), Some(1));
        assert_eq!(
            preview_index(&editor, VK_NUMPAD2.0, KeyboardEvent::default()),
            None
        );
        for vk in [VK_NUMPAD0.0, VK_DOWN.0, b'2' as u16] {
            assert_eq!(preview_index(&editor, vk, kp2), None);
        }
        editor.process_keyevent(map_ascii(&QWERTY_MAP, b'h'));
        assert!(editor.entering_syllable());
        assert_eq!(preview_index(&editor, VK_NUMPAD2.0, kp2), None);
    }

    #[test]
    fn simulated_layout_keeps_navigation_separate_from_keypad() {
        let mut editor = composing();
        let mut key_state = [0; 256];
        key_state[VK_NUMLOCK.0 as usize] = 1;
        let keymap = KeymapOp::Code(&INVERTED_DVORAK_MAP);
        for (vk, scan_code, sym) in [
            (VK_LEFT.0, 0x4b, keysym::SYM_LEFT),
            (VK_RIGHT.0, 0x4d, keysym::SYM_RIGHT),
            (VK_DOWN.0, 0x50, keysym::SYM_DOWN),
        ] {
            let ev = SystemKeyboardEvent {
                vk,
                repeat: false,
                scan_code,
                ascii_code: 0,
                key_state,
            };
            let evt = ev.to_keyboard_event(preview_keymap(vk, keymap));
            assert_eq!(evt.ksym, sym);
            assert_eq!(preview_index(&editor, vk, evt), None);
            editor.process_keyevent(evt);
        }
        assert!(editor.is_selecting());
        assert_eq!(editor.len(), 1);
    }

    #[test]
    fn expansion_requires_vertical_cursor_selection_and_is_independent_of_pictures() {
        let mut cfg = ChewingTsfConfig {
            cursor_cand_list: true,
            cand_per_row: 1,
            show_panel_image: false,
            ..Default::default()
        };
        assert!(expansion_enabled(&cfg, true));
        assert!(!expansion_enabled(&cfg, false));
        cfg.show_panel_image = true;
        cfg.expand_candidates = false;
        assert!(!expansion_enabled(&cfg, true));
        cfg.expand_candidates = true;
        cfg.cursor_cand_list = false;
        assert!(!expansion_enabled(&cfg, true));
        cfg.cursor_cand_list = true;
        cfg.cand_per_row = 2;
        assert!(!expansion_enabled(&cfg, true));
    }

    #[test]
    fn expansion_uses_the_configured_keys_and_physical_keypad() {
        let keys = SEL_KEYS[1];
        assert_eq!(
            expanded_index(b'D' as u16, Keysym::from('d'), keys),
            Some(2)
        );
        assert_eq!(expanded_index(b'3' as u16, keysym::SYM_3, keys), None);
        assert_eq!(expanded_index(VK_NUMPAD2.0, keysym::SYM_KP2, keys), Some(1));
        assert_eq!(expanded_index(VK_NUMPAD0.0, keysym::SYM_KP0, keys), None);
        assert!(!SystemKeyboardEvent::new(VK_DOWN.0, 1).repeat);
        assert!(SystemKeyboardEvent::new(VK_RIGHT.0, 1 << 30).repeat);
    }

    #[test]
    fn aligned_selection_matches_the_highlight_in_the_editor() {
        let mut editor = composing();
        let ce = "ㄘㄜˋ".parse().unwrap();
        for word in ["策", "廁", "惻", "澈", "撤"] {
            editor.learn_phrase(&[ce], word).unwrap();
        }
        editor.start_selecting().unwrap();
        let items = editor.all_candidates().unwrap();
        assert!(items.len() >= 8);
        align_page(&mut editor, 3).unwrap();
        assert_eq!(editor.paginated_candidates().unwrap()[0], items[6]);
        align_page(&mut editor, 1).unwrap();
        editor.select(1).unwrap();
        assert_eq!(editor.display(), items[3]);
        assert!(!editor.is_selecting());
    }

    #[test]
    fn libchewing_handles_keypad_on_the_selected_page() {
        let mut editor = composing();
        press(&mut editor, keysym::SYM_DOWN);
        press(&mut editor, keysym::SYM_PAGEDOWN);
        let page = CandidatePage::read(&editor).unwrap();
        assert_eq!(page.current_page, 2);
        let kp1 = KeyboardEvent::builder()
            .code(keycode::KEY_KP1)
            .ksym(keysym::SYM_KP1)
            .num_lock_if(true)
            .build();
        assert_eq!(preview_index(&editor, VK_NUMPAD1.0, kp1), None);
        editor.process_keyevent(kp1);
        assert_eq!(editor.display(), page.items[0]);
        assert!(!editor.is_selecting());
    }
}
