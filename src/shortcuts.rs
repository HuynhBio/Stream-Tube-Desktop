//! Customizable keyboard shortcuts for playback, player view, and app navigation.
use gpui_kit::KeyDownEvent;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Playback,
    View,
    Navigation,
}

impl Category {
    pub const ALL: &[Self] = &[Self::Playback, Self::View, Self::Navigation];

    pub fn title(self) -> &'static str {
        match self {
            Self::Playback => "Playback",
            Self::View => "Player view",
            Self::Navigation => "Navigation & app",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    // Playback
    PlayPause,
    SeekBackShort,
    SeekForwardShort,
    SeekBackLong,
    SeekForwardLong,
    VolumeUp,
    VolumeDown,
    Mute,
    Captions,
    SubTranslate,
    SpeedDown,
    SpeedUp,
    ResetSpeed,
    QualityUp,
    QualityDown,
    ToggleLoop,
    Screenshot,
    JumpToLive,
    FramePrev,
    FrameNext,
    ChapterPrev,
    ChapterNext,
    NextVideo,
    PrevVideo,
    AudioOnly,
    AbMarkA,
    AbMarkB,
    AbClear,
    // Player view
    Fullscreen,
    Theater,
    FillWindow,
    Miniplayer,
    AspectRatio,
    RotateVideo,
    Stats,
    // Navigation & app
    ToggleSidebar,
    FocusSearch,
    Refresh,
    NavBack,
    NavForward,
    NewTab,
    NewIncognitoTab,
    CloseTab,
    NextTab,
    PrevTab,
    NewWindow,
    OpenLink,
    OpenSettings,
    ZoomIn,
    ZoomOut,
    ResetZoom,
}

pub const ALL: &[Action] = &[
    Action::PlayPause,
    Action::SeekBackShort,
    Action::SeekForwardShort,
    Action::SeekBackLong,
    Action::SeekForwardLong,
    Action::VolumeUp,
    Action::VolumeDown,
    Action::Mute,
    Action::Captions,
    Action::SubTranslate,
    Action::SpeedDown,
    Action::SpeedUp,
    Action::ResetSpeed,
    Action::QualityUp,
    Action::QualityDown,
    Action::ToggleLoop,
    Action::Screenshot,
    Action::JumpToLive,
    Action::FramePrev,
    Action::FrameNext,
    Action::ChapterPrev,
    Action::ChapterNext,
    Action::NextVideo,
    Action::PrevVideo,
    Action::AudioOnly,
    Action::AbMarkA,
    Action::AbMarkB,
    Action::AbClear,
    Action::Fullscreen,
    Action::Theater,
    Action::FillWindow,
    Action::Miniplayer,
    Action::AspectRatio,
    Action::RotateVideo,
    Action::Stats,
    Action::ToggleSidebar,
    Action::FocusSearch,
    Action::Refresh,
    Action::NavBack,
    Action::NavForward,
    Action::NewTab,
    Action::NewIncognitoTab,
    Action::CloseTab,
    Action::NextTab,
    Action::PrevTab,
    Action::NewWindow,
    Action::OpenLink,
    Action::OpenSettings,
    Action::ZoomIn,
    Action::ZoomOut,
    Action::ResetZoom,
];

impl Action {
    pub fn id(self) -> &'static str {
        match self {
            Self::PlayPause => "play_pause",
            Self::SeekBackShort => "seek_back_short",
            Self::SeekForwardShort => "seek_forward_short",
            Self::SeekBackLong => "seek_back_long",
            Self::SeekForwardLong => "seek_forward_long",
            Self::VolumeUp => "volume_up",
            Self::VolumeDown => "volume_down",
            Self::Mute => "mute",
            Self::Captions => "captions",
            Self::SubTranslate => "sub_translate",
            Self::SpeedDown => "speed_down",
            Self::SpeedUp => "speed_up",
            Self::ResetSpeed => "reset_speed",
            Self::QualityUp => "quality_up",
            Self::QualityDown => "quality_down",
            Self::ToggleLoop => "toggle_loop",
            Self::Screenshot => "screenshot",
            Self::JumpToLive => "jump_to_live",
            Self::FramePrev => "frame_prev",
            Self::FrameNext => "frame_next",
            Self::ChapterPrev => "chapter_prev",
            Self::ChapterNext => "chapter_next",
            Self::NextVideo => "next_video",
            Self::PrevVideo => "prev_video",
            Self::AudioOnly => "audio_only",
            Self::AbMarkA => "ab_mark_a",
            Self::AbMarkB => "ab_mark_b",
            Self::AbClear => "ab_clear",
            Self::Fullscreen => "fullscreen",
            Self::Theater => "theater",
            Self::FillWindow => "fill_window",
            Self::Miniplayer => "miniplayer",
            Self::AspectRatio => "aspect_ratio",
            Self::RotateVideo => "rotate_video",
            Self::Stats => "stats",
            Self::ToggleSidebar => "toggle_sidebar",
            Self::FocusSearch => "focus_search",
            Self::Refresh => "refresh",
            Self::NavBack => "nav_back",
            Self::NavForward => "nav_forward",
            Self::NewTab => "new_tab",
            Self::NewIncognitoTab => "new_incognito_tab",
            Self::CloseTab => "close_tab",
            Self::NextTab => "next_tab",
            Self::PrevTab => "prev_tab",
            Self::NewWindow => "new_window",
            Self::OpenLink => "open_link",
            Self::OpenSettings => "open_settings",
            Self::ZoomIn => "zoom_in",
            Self::ZoomOut => "zoom_out",
            Self::ResetZoom => "reset_zoom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::PlayPause => "Play / pause",
            Self::SeekBackShort => "Seek backward",
            Self::SeekForwardShort => "Seek forward",
            Self::SeekBackLong => "Seek backward 10s",
            Self::SeekForwardLong => "Seek forward 10s",
            Self::VolumeUp => "Volume up",
            Self::VolumeDown => "Volume down",
            Self::Mute => "Mute / Unmute",
            Self::Captions => "Subtitles/CC",
            Self::SubTranslate => "Real-time subtitle translation",
            Self::SpeedDown => "Decrease playback speed",
            Self::SpeedUp => "Increase playback speed",
            Self::ResetSpeed => "Reset playback speed",
            Self::QualityUp => "Raise video quality",
            Self::QualityDown => "Lower video quality",
            Self::ToggleLoop => "Loop",
            Self::Screenshot => "Screenshot",
            Self::JumpToLive => "Jump to live",
            Self::FramePrev => "Previous frame",
            Self::FrameNext => "Next frame",
            Self::ChapterPrev => "Previous chapter",
            Self::ChapterNext => "Next chapter",
            Self::NextVideo => "Next video",
            Self::PrevVideo => "Previous video",
            Self::AudioOnly => "Audio only",
            Self::AbMarkA => "A-B repeat: mark A",
            Self::AbMarkB => "A-B repeat: mark B",
            Self::AbClear => "A-B repeat: clear",
            Self::Fullscreen => "Full screen",
            Self::Theater => "Theater mode",
            Self::FillWindow => "Fill the window",
            Self::Miniplayer => "Miniplayer",
            Self::AspectRatio => "Aspect ratio",
            Self::RotateVideo => "Video rotation",
            Self::Stats => "Stats for nerds",
            Self::ToggleSidebar => "Toggle sidebar",
            Self::FocusSearch => "Focus search",
            Self::Refresh => "Refresh",
            Self::NavBack => "Back",
            Self::NavForward => "Forward",
            Self::NewTab => "New tab",
            Self::NewIncognitoTab => "New incognito tab",
            Self::CloseTab => "Close tab",
            Self::NextTab => "Next tab",
            Self::PrevTab => "Previous tab",
            Self::NewWindow => "New window",
            Self::OpenLink => "Open YouTube link",
            Self::OpenSettings => "Open settings",
            Self::ZoomIn => "Zoom in",
            Self::ZoomOut => "Zoom out",
            Self::ResetZoom => "Reset zoom",
        }
    }

    pub fn default_binding(self) -> &'static str {
        match self {
            Self::PlayPause => "k",
            Self::SeekBackShort => "left",
            Self::SeekForwardShort => "right",
            Self::SeekBackLong => "j",
            Self::SeekForwardLong => "l",
            Self::VolumeUp => "up",
            Self::VolumeDown => "down",
            Self::Mute => "m",
            Self::Captions => "c",
            Self::SubTranslate => "shift+c",
            Self::SpeedDown => "<",
            Self::SpeedUp => ">",
            Self::ResetSpeed => "backspace",
            Self::QualityUp => "ctrl+shift+up",
            Self::QualityDown => "ctrl+shift+down",
            Self::ToggleLoop => "shift+l",
            Self::Screenshot => "shift+s",
            Self::JumpToLive => "shift+e",
            Self::FramePrev => ",",
            Self::FrameNext => ".",
            Self::ChapterPrev => "ctrl+left",
            Self::ChapterNext => "ctrl+right",
            Self::NextVideo => "shift+n",
            Self::PrevVideo => "shift+p",
            Self::AudioOnly => "a",
            Self::AbMarkA => "shift+a",
            Self::AbMarkB => "shift+b",
            Self::AbClear => "shift+x",
            Self::Fullscreen => "f",
            Self::Theater => "t",
            Self::FillWindow => "'",
            Self::Miniplayer => "i",
            Self::AspectRatio => "z",
            Self::RotateVideo => "r",
            Self::Stats => "shift+i",
            Self::ToggleSidebar => "ctrl+b",
            Self::FocusSearch => "/",
            Self::Refresh => "ctrl+r",
            Self::NavBack => "alt+left",
            Self::NavForward => "alt+right",
            Self::NewTab => "ctrl+t",
            Self::NewIncognitoTab => "ctrl+shift+n",
            Self::CloseTab => "ctrl+w",
            Self::NextTab => "ctrl+tab",
            Self::PrevTab => "ctrl+shift+tab",
            Self::NewWindow => "ctrl+n",
            Self::OpenLink => "ctrl+o",
            Self::OpenSettings => "ctrl+,",
            Self::ZoomIn => "ctrl+=",
            Self::ZoomOut => "ctrl+-",
            Self::ResetZoom => "ctrl+0",
        }
    }

    pub fn category(self) -> Category {
        match self {
            Self::PlayPause
            | Self::SeekBackShort
            | Self::SeekForwardShort
            | Self::SeekBackLong
            | Self::SeekForwardLong
            | Self::VolumeUp
            | Self::VolumeDown
            | Self::Mute
            | Self::Captions
            | Self::SubTranslate
            | Self::SpeedDown
            | Self::SpeedUp
            | Self::ResetSpeed
            | Self::QualityUp
            | Self::QualityDown
            | Self::ToggleLoop
            | Self::Screenshot
            | Self::JumpToLive
            | Self::FramePrev
            | Self::FrameNext
            | Self::ChapterPrev
            | Self::ChapterNext
            | Self::NextVideo
            | Self::PrevVideo
            | Self::AudioOnly
            | Self::AbMarkA
            | Self::AbMarkB
            | Self::AbClear => Category::Playback,
            Self::Fullscreen
            | Self::Theater
            | Self::FillWindow
            | Self::Miniplayer
            | Self::AspectRatio
            | Self::RotateVideo
            | Self::Stats => Category::View,
            Self::ToggleSidebar
            | Self::FocusSearch
            | Self::Refresh
            | Self::NavBack
            | Self::NavForward
            | Self::NewTab
            | Self::NewIncognitoTab
            | Self::CloseTab
            | Self::NextTab
            | Self::PrevTab
            | Self::NewWindow
            | Self::OpenLink
            | Self::OpenSettings
            | Self::ZoomIn
            | Self::ZoomOut
            | Self::ResetZoom => Category::Navigation,
        }
    }
}

/// Maps Russian keyboard layout characters to their US key positions.
pub fn normalize_key_name(key: &str) -> &str {
    match key {
        "ф" | "Ф" => "a",
        "и" | "И" => "b",
        "с" | "С" => "c",
        "в" | "В" => "d",
        "у" | "У" => "e",
        "а" | "А" => "f",
        "п" | "П" => "g",
        "р" | "Р" => "h",
        "ш" | "Ш" => "i",
        "о" | "О" => "j",
        "л" | "Л" => "k",
        "д" | "Д" => "l",
        "ь" | "Ь" => "m",
        "т" | "Т" => "n",
        "щ" | "Щ" => "o",
        "з" | "З" => "p",
        "й" | "Й" => "q",
        "к" | "К" => "r",
        "ы" | "Ы" => "s",
        "е" | "Е" => "t",
        "г" | "Г" => "u",
        "м" | "М" => "v",
        "ц" | "Ц" => "w",
        "ч" | "Ч" => "x",
        "н" | "Н" => "y",
        "я" | "Я" => "z",
        "б" => ",",
        "Б" => "<",
        "ю" => ".",
        "Ю" => ">",
        "э" => "'",
        "Э" => "\"",
        _ => key,
    }
}

fn is_modifier_only(key: &str) -> bool {
    matches!(
        key,
        "" | "control"
            | "ctrl"
            | "shift"
            | "alt"
            | "option"
            | "meta"
            | "super"
            | "platform"
            | "capslock"
            | "numlock"
            | "scrolllock"
            | "fn"
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct KeyBind {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: String,
}

impl KeyBind {
    pub fn from_parts(ctrl: bool, alt: bool, shift: bool, raw_key: &str, key_char: Option<&str>) -> Option<Self> {
        let lower_raw = normalize_key_name(raw_key).to_ascii_lowercase();
        if is_modifier_only(&lower_raw) {
            return None;
        }
        // On US and ISO keyboards, `<`, `>`, and `+` may arrive either as shifted `,`/`.`/`=`
        // or directly as `key_char`. Normalize them to a single layout-agnostic binding.
        if !ctrl && !alt {
            let symbol = match (lower_raw.as_str(), shift, key_char) {
                (_, _, Some("<")) | (",", true, _) | ("<", _, _) => Some("<"),
                (_, _, Some(">")) | (".", true, _) | (">", _, _) => Some(">"),
                (_, _, Some("+")) | ("=", true, _) | ("+", _, _) => Some("+"),
                (_, _, Some("-")) => Some("-"),
                _ => None,
            };
            if let Some(sym) = symbol {
                return Some(Self { ctrl: false, alt: false, shift: false, key: sym.to_string() });
            }
        }
        Some(Self { ctrl, alt, shift, key: lower_raw })
    }

    pub fn from_event(ev: &KeyDownEvent) -> Option<Self> {
        let m = &ev.keystroke.modifiers;
        if m.platform {
            return None;
        }
        Self::from_parts(m.control, m.alt, m.shift, &ev.keystroke.key, ev.keystroke.key_char.as_deref())
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.is_empty() {
            return None;
        }
        // Special case: bare `+` or `ctrl++`
        let (mut ctrl, mut alt, mut shift) = (false, false, false);
        let mut rest = s;
        loop {
            let lower = rest.to_ascii_lowercase();
            if lower.starts_with("ctrl+") && rest.len() > 5 {
                ctrl = true;
                rest = &rest[5..];
            } else if lower.starts_with("control+") && rest.len() > 8 {
                ctrl = true;
                rest = &rest[8..];
            } else if lower.starts_with("alt+") && rest.len() > 4 {
                alt = true;
                rest = &rest[4..];
            } else if lower.starts_with("shift+") && rest.len() > 6 {
                shift = true;
                rest = &rest[6..];
            } else {
                break;
            }
        }
        let key = normalize_key_name(rest).to_ascii_lowercase();
        if is_modifier_only(&key) {
            return None;
        }
        Some(Self { ctrl, alt, shift, key })
    }

    pub fn to_canonical(&self) -> String {
        let mut out = String::new();
        if self.ctrl {
            out.push_str("ctrl+");
        }
        if self.alt {
            out.push_str("alt+");
        }
        if self.shift {
            out.push_str("shift+");
        }
        out.push_str(&self.key);
        out
    }

    pub fn display(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".into());
        }
        if self.alt {
            parts.push("Alt".into());
        }
        if self.shift {
            parts.push("Shift".into());
        }
        let label = match self.key.as_str() {
            "space" => "Space".into(),
            "left" => "←".into(),
            "right" => "→".into(),
            "up" => "↑".into(),
            "down" => "↓".into(),
            "enter" | "return" => "Enter".into(),
            "escape" => "Esc".into(),
            "backspace" => "Backspace".into(),
            "delete" => "Delete".into(),
            "tab" => "Tab".into(),
            "home" => "Home".into(),
            "end" => "End".into(),
            "pageup" => "PgUp".into(),
            "pagedown" => "PgDn".into(),
            k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphabetic() => k.to_ascii_uppercase(),
            k if k.starts_with('f') && k.len() <= 3 && k[1..].chars().all(|c| c.is_ascii_digit()) => k.to_ascii_uppercase(),
            k => k.to_string(),
        };
        parts.push(label);
        parts.join("+")
    }
}

/// Effective canonical binding string for `action` (empty string means disabled).
pub fn binding_for(overrides: &HashMap<String, String>, action: Action) -> String {
    match overrides.get(action.id()) {
        Some(v) => v.clone(),
        None => action.default_binding().to_string(),
    }
}

pub fn is_custom(overrides: &HashMap<String, String>, action: Action) -> bool {
    overrides.get(action.id()).is_some_and(|v| v != action.default_binding())
}

/// Human-readable display text for `action`'s active binding (empty when unassigned).
pub fn display_for(overrides: &HashMap<String, String>, action: Action) -> String {
    KeyBind::parse(&binding_for(overrides, action))
        .map(|b| b.display())
        .unwrap_or_default()
}

/// Whether `ev` matches `action`'s configured shortcut.
pub fn matches_event(overrides: &HashMap<String, String>, action: Action, ev: &KeyDownEvent) -> bool {
    let Some(pressed) = KeyBind::from_event(ev) else { return false };
    matches_bind(overrides, action, &pressed)
}

pub fn matches_bind(overrides: &HashMap<String, String>, action: Action, pressed: &KeyBind) -> bool {
    let raw = binding_for(overrides, action);
    let Some(expected) = KeyBind::parse(&raw) else { return false };
    if expected == *pressed {
        return true;
    }
    // Keep secondary aliases working while the action is at its default binding.
    if !is_custom(overrides, action) {
        match action {
            Action::SpeedDown if !pressed.ctrl && !pressed.alt && !pressed.shift && pressed.key == "-" => return true,
            Action::SpeedUp if !pressed.ctrl && !pressed.alt && !pressed.shift && pressed.key == "+" => return true,
            Action::Refresh if !pressed.ctrl && !pressed.alt && !pressed.shift && pressed.key == "f5" => return true,
            Action::NextTab if pressed.ctrl && !pressed.alt && !pressed.shift && pressed.key == "pagedown" => return true,
            Action::PrevTab if pressed.ctrl && !pressed.alt && !pressed.shift && pressed.key == "pageup" => return true,
            Action::ZoomIn if pressed.ctrl && !pressed.alt && matches!(pressed.key.as_str(), "+" | "=") => return true,
            Action::ZoomOut if pressed.ctrl && !pressed.alt && pressed.key == "-" => return true,
            _ => {}
        }
    }
    false
}

/// First action in `actions` whose binding matches `ev`.
pub fn match_in(overrides: &HashMap<String, String>, actions: &[Action], ev: &KeyDownEvent) -> Option<Action> {
    let pressed = KeyBind::from_event(ev)?;
    actions.iter().copied().find(|&a| matches_bind(overrides, a, &pressed))
}

/// Assigns `canonical` to `action`. If another action uses the same binding,
/// that action is cleared and returned so the UI can inform the user.
pub fn set_binding(overrides: &mut HashMap<String, String>, action: Action, canonical: &str) -> Option<Action> {
    let normalized = KeyBind::parse(canonical).map(|b| b.to_canonical()).unwrap_or_default();
    let mut cleared = None;
    if !normalized.is_empty() {
        for &other in ALL {
            if other != action && binding_for(overrides, other) == normalized {
                clear_binding(overrides, other);
                cleared = Some(other);
            }
        }
    }
    if normalized == action.default_binding() {
        overrides.remove(action.id());
    } else {
        overrides.insert(action.id().to_string(), normalized);
    }
    cleared
}

/// Unassigns (disables) `action`.
pub fn clear_binding(overrides: &mut HashMap<String, String>, action: Action) {
    if action.default_binding().is_empty() {
        overrides.remove(action.id());
    } else {
        overrides.insert(action.id().to_string(), String::new());
    }
}

/// Restores `action` to its default binding (clearing any conflicting custom binding).
pub fn reset_binding(overrides: &mut HashMap<String, String>, action: Action) -> Option<Action> {
    set_binding(overrides, action, action.default_binding())
}

/// Resets every shortcut back to its built-in default.
pub fn reset_all(overrides: &mut HashMap<String, String>) {
    overrides.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_formats_and_normalizes_bindings() {
        let b = KeyBind::parse("Shift+N").unwrap();
        assert_eq!(b.to_canonical(), "shift+n");
        assert_eq!(b.display(), "Shift+N");

        let b = KeyBind::parse("ctrl+left").unwrap();
        assert_eq!(b.to_canonical(), "ctrl+left");
        assert_eq!(b.display(), "Ctrl+←");

        let b = KeyBind::parse("f5").unwrap();
        assert_eq!(b.display(), "F5");

        assert_eq!(KeyBind::parse(""), None);
        assert_eq!(KeyBind::parse("shift"), None);
    }

    #[test]
    fn normalizes_russian_and_shifted_speed_keys() {
        assert_eq!(normalize_key_name("л"), "k");
        assert_eq!(normalize_key_name("Ю"), ">");
        assert_eq!(
            KeyBind::from_parts(false, false, true, ".", Some(">")).unwrap().to_canonical(),
            ">"
        );
        assert_eq!(
            KeyBind::from_parts(false, false, true, ",", Some("<")).unwrap().to_canonical(),
            "<"
        );
        assert_eq!(
            KeyBind::from_parts(false, false, true, "=", Some("+")).unwrap().to_canonical(),
            "+"
        );
    }

    #[test]
    fn resolves_conflicts_clears_and_resets() {
        let mut map = HashMap::new();
        // Rebinding Fullscreen to "k" clears PlayPause's default "k"
        let conflict = set_binding(&mut map, Action::Fullscreen, "k");
        assert_eq!(conflict, Some(Action::PlayPause));
        assert_eq!(binding_for(&map, Action::Fullscreen), "k");
        assert_eq!(binding_for(&map, Action::PlayPause), "");
        assert!(is_custom(&map, Action::Fullscreen));
        assert!(is_custom(&map, Action::PlayPause));

        // Resetting PlayPause restores "k" and clears Fullscreen
        let conflict2 = reset_binding(&mut map, Action::PlayPause);
        assert_eq!(conflict2, Some(Action::Fullscreen));
        assert_eq!(binding_for(&map, Action::PlayPause), "k");
        assert!(!is_custom(&map, Action::PlayPause));

        reset_all(&mut map);
        assert!(map.is_empty());
        assert_eq!(binding_for(&map, Action::Fullscreen), "f");
    }

    #[test]
    fn default_speed_aliases_keep_minus_and_plus_working() {
        let mut map = HashMap::new();
        let minus = KeyBind::parse("-").unwrap();
        let plus = KeyBind::parse("+").unwrap();
        assert!(matches_bind(&map, Action::SpeedDown, &minus));
        assert!(matches_bind(&map, Action::SpeedUp, &plus));

        // Rebinding SpeedUp disables the default `+` alias
        set_binding(&mut map, Action::SpeedUp, "]");
        assert!(!matches_bind(&map, Action::SpeedUp, &plus));
        assert!(matches_bind(&map, Action::SpeedUp, &KeyBind::parse("]").unwrap()));
    }

    #[test]
    fn all_default_bindings_are_unique_and_valid() {
        let mut ids = std::collections::HashSet::new();
        let mut defaults = std::collections::HashSet::new();
        for &action in ALL {
            assert!(ids.insert(action.id()), "duplicate action id: {}", action.id());
            let def = action.default_binding();
            if !def.is_empty() {
                let parsed = KeyBind::parse(def).unwrap_or_else(|| panic!("invalid default binding {def} for {}", action.id()));
                assert_eq!(parsed.to_canonical(), def, "non-canonical default binding for {}", action.id());
                assert!(defaults.insert(def), "duplicate default binding {def} on {}", action.id());
            }
        }
    }

    #[test]
    fn default_navigation_and_zoom_aliases_work() {
        let map = HashMap::new();
        assert!(matches_bind(&map, Action::Refresh, &KeyBind::parse("f5").unwrap()));
        assert!(matches_bind(&map, Action::NextTab, &KeyBind::parse("ctrl+pagedown").unwrap()));
        assert!(matches_bind(&map, Action::PrevTab, &KeyBind::parse("ctrl+pageup").unwrap()));
        assert!(matches_bind(&map, Action::ZoomIn, &KeyBind::parse("ctrl++").unwrap()));
        assert!(matches_bind(&map, Action::ZoomIn, &KeyBind::parse("ctrl+shift+=").unwrap()));
        assert!(matches_bind(&map, Action::ZoomOut, &KeyBind::parse("ctrl+shift+-").unwrap()));
    }
}

