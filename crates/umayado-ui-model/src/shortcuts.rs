use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EditPlaybackAction {
    Toggle,
    PlayRowStart,
    SkipBack,
    SkipForward,
}

impl EditPlaybackAction {
    pub const ALL: [Self; 4] = [
        Self::Toggle,
        Self::PlayRowStart,
        Self::SkipBack,
        Self::SkipForward,
    ];

    #[must_use]
    pub const fn japanese(self) -> &'static str {
        match self {
            Self::Toggle => "再生と停止",
            Self::PlayRowStart => "行の先頭から再生",
            Self::SkipBack => "数秒戻る",
            Self::SkipForward => "数秒進む",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShortcutKey {
    Letter(char),
    Digit(u8),
    Function(u8),
    Enter,
    Space,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Tab,
    Backspace,
    Delete,
    Insert,
    Escape,
}

impl ShortcutKey {
    #[must_use]
    pub fn letter(character: char) -> Option<Self> {
        character
            .is_ascii_alphabetic()
            .then(|| Self::Letter(character.to_ascii_uppercase()))
    }

    #[must_use]
    pub const fn digit(digit: u8) -> Option<Self> {
        if digit <= 9 {
            Some(Self::Digit(digit))
        } else {
            None
        }
    }

    #[must_use]
    pub const fn function(number: u8) -> Option<Self> {
        if number >= 1 && number <= 12 {
            Some(Self::Function(number))
        } else {
            None
        }
    }

    #[must_use]
    pub fn display_label(self) -> String {
        match self {
            Self::Letter(character) => character.to_string(),
            Self::Digit(digit) => digit.to_string(),
            Self::Function(number) => format!("F{number}"),
            Self::Enter => "Enter".to_owned(),
            Self::Space => "Space".to_owned(),
            Self::Up => "↑".to_owned(),
            Self::Down => "↓".to_owned(),
            Self::Left => "←".to_owned(),
            Self::Right => "→".to_owned(),
            Self::Home => "Home".to_owned(),
            Self::End => "End".to_owned(),
            Self::PageUp => "PageUp".to_owned(),
            Self::PageDown => "PageDown".to_owned(),
            Self::Tab => "Tab".to_owned(),
            Self::Backspace => "Backspace".to_owned(),
            Self::Delete => "Delete".to_owned(),
            Self::Insert => "Insert".to_owned(),
            Self::Escape => "Esc".to_owned(),
        }
    }

    #[must_use]
    pub fn encode_token(self) -> String {
        match self {
            Self::Letter(character) => character.to_ascii_lowercase().to_string(),
            Self::Digit(digit) => digit.to_string(),
            Self::Function(number) => format!("f{number}"),
            Self::Enter => "enter".to_owned(),
            Self::Space => "space".to_owned(),
            Self::Up => "up".to_owned(),
            Self::Down => "down".to_owned(),
            Self::Left => "left".to_owned(),
            Self::Right => "right".to_owned(),
            Self::Home => "home".to_owned(),
            Self::End => "end".to_owned(),
            Self::PageUp => "pageup".to_owned(),
            Self::PageDown => "pagedown".to_owned(),
            Self::Tab => "tab".to_owned(),
            Self::Backspace => "backspace".to_owned(),
            Self::Delete => "delete".to_owned(),
            Self::Insert => "insert".to_owned(),
            Self::Escape => "escape".to_owned(),
        }
    }

    #[must_use]
    pub fn parse_token(token: &str) -> Option<Self> {
        match token {
            "enter" => return Some(Self::Enter),
            "space" => return Some(Self::Space),
            "up" => return Some(Self::Up),
            "down" => return Some(Self::Down),
            "left" => return Some(Self::Left),
            "right" => return Some(Self::Right),
            "home" => return Some(Self::Home),
            "end" => return Some(Self::End),
            "pageup" => return Some(Self::PageUp),
            "pagedown" => return Some(Self::PageDown),
            "tab" => return Some(Self::Tab),
            "backspace" => return Some(Self::Backspace),
            "delete" => return Some(Self::Delete),
            "insert" => return Some(Self::Insert),
            "escape" => return Some(Self::Escape),
            _ => {}
        }
        let mut bytes = token.bytes();
        let first = bytes.next()?;
        if bytes.next().is_some() {
            let rest = token.strip_prefix('f')?;
            if rest.is_empty()
                || rest.starts_with('0')
                || !rest.bytes().all(|byte| byte.is_ascii_digit())
            {
                return None;
            }
            return rest.parse::<u8>().ok().and_then(Self::function);
        }
        match first {
            b'a'..=b'z' => Some(Self::Letter(char::from(first.to_ascii_uppercase()))),
            b'0'..=b'9' => Some(Self::Digit(first - b'0')),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EditShortcut {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: ShortcutKey,
}

impl EditShortcut {
    #[must_use]
    pub const fn new(ctrl: bool, alt: bool, shift: bool, key: ShortcutKey) -> Self {
        Self {
            ctrl,
            alt,
            shift,
            key,
        }
    }

    #[must_use]
    pub const fn alt(key: ShortcutKey) -> Self {
        Self::new(false, true, false, key)
    }

    #[must_use]
    pub const fn ctrl(key: ShortcutKey) -> Self {
        Self::new(true, false, false, key)
    }

    #[must_use]
    pub const fn shift(key: ShortcutKey) -> Self {
        Self::new(false, false, true, key)
    }

    #[must_use]
    pub fn display_label(self) -> String {
        let mut label = String::new();
        for (held, word) in [
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
        ] {
            if held {
                if !label.is_empty() {
                    label.push_str(" + ");
                }
                label.push_str(word);
            }
        }
        if !label.is_empty() {
            label.push_str(" + ");
        }
        label.push_str(&self.key.display_label());
        label
    }

    #[must_use]
    pub fn encode(self) -> String {
        let mut encoded = String::new();
        for (held, word) in [
            (self.ctrl, "ctrl"),
            (self.alt, "alt"),
            (self.shift, "shift"),
        ] {
            if held {
                if !encoded.is_empty() {
                    encoded.push('+');
                }
                encoded.push_str(word);
            }
        }
        if !encoded.is_empty() {
            encoded.push('+');
        }
        encoded.push_str(&self.key.encode_token());
        encoded
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut last_modifier: Option<u8> = None;
        let mut key: Option<ShortcutKey> = None;
        for token in text.split('+') {
            if token.is_empty() {
                return None;
            }
            let modifier = match token {
                "ctrl" => Some((0_u8, &mut ctrl)),
                "alt" => Some((1_u8, &mut alt)),
                "shift" => Some((2_u8, &mut shift)),
                _ => None,
            };
            if let Some((rank, slot)) = modifier {
                if key.is_some() || last_modifier.is_some_and(|last| rank <= last) {
                    return None;
                }
                *slot = true;
                last_modifier = Some(rank);
            } else {
                if key.is_some() {
                    return None;
                }
                key = Some(ShortcutKey::parse_token(token)?);
            }
        }
        Some(Self {
            ctrl,
            alt,
            shift,
            key: key?,
        })
    }
}

impl fmt::Display for EditShortcut {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.display_label())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutConflict {
    TypingOrNavigation,
    ReservedForEditing(&'static str),
    ReservedByApp(&'static str),
    ReservedBySystem(&'static str),
    DuplicateEditAction(EditPlaybackAction),
}

impl ShortcutConflict {
    #[must_use]
    pub fn japanese(self, attempted: EditShortcut) -> String {
        let label = attempted.display_label();
        match self {
            Self::TypingOrNavigation => {
                format!("{label} は文字入力やカーソル移動に使用するため設定できません。")
            }
            Self::ReservedForEditing(name)
            | Self::ReservedByApp(name)
            | Self::ReservedBySystem(name) => {
                format!("{label} は「{name}」と競合するため設定できません。")
            }
            Self::DuplicateEditAction(other) => {
                format!(
                    "{label} は「{}」に割り当てられているため設定できません。",
                    other.japanese()
                )
            }
        }
    }
}

pub fn validate_edit_shortcut(shortcut: EditShortcut) -> Result<(), ShortcutConflict> {
    let EditShortcut {
        ctrl,
        alt,
        shift,
        key,
    } = shortcut;
    if !ctrl && alt && !shift && matches!(key, ShortcutKey::Function(4)) {
        return Err(ShortcutConflict::ReservedBySystem("Windows の操作"));
    }
    if !ctrl && alt && matches!(key, ShortcutKey::Tab) {
        return Err(ShortcutConflict::ReservedBySystem("Windows の操作"));
    }
    if !ctrl && alt && !shift && matches!(key, ShortcutKey::Space) {
        return Err(ShortcutConflict::ReservedBySystem("Windows の操作"));
    }
    if !ctrl && alt && matches!(key, ShortcutKey::Escape) {
        return Err(ShortcutConflict::ReservedBySystem("Windows の操作"));
    }
    if ctrl && !alt && matches!(key, ShortcutKey::Escape) {
        return Err(ShortcutConflict::ReservedBySystem("Windows の操作"));
    }
    if ctrl && alt && matches!(key, ShortcutKey::Tab | ShortcutKey::Delete) {
        return Err(ShortcutConflict::ReservedBySystem("Windows の操作"));
    }
    if !ctrl && !shift && matches!(key, ShortcutKey::Function(10)) {
        return Err(ShortcutConflict::ReservedBySystem(
            "メニューバー・日本語入力の操作",
        ));
    }
    if !ctrl && !alt && !shift && matches!(key, ShortcutKey::Function(6..=9)) {
        return Err(ShortcutConflict::ReservedForEditing("日本語入力の変換"));
    }
    if !ctrl && !alt && !shift && matches!(key, ShortcutKey::Escape) {
        return Err(ShortcutConflict::ReservedByApp("入力のキャンセル"));
    }
    if !ctrl && !alt && !shift && matches!(key, ShortcutKey::Function(2)) {
        return Err(ShortcutConflict::ReservedByApp("編集開始・名前変更"));
    }
    if !ctrl && !alt && shift && matches!(key, ShortcutKey::Function(10)) {
        return Err(ShortcutConflict::ReservedByApp("メニューを開く"));
    }
    if ctrl && !alt && !shift {
        match key {
            ShortcutKey::Letter('O') => {
                return Err(ShortcutConflict::ReservedByApp("音声ファイルを開く"));
            }
            ShortcutKey::Letter('I') => return Err(ShortcutConflict::ReservedByApp("行を挿入")),
            ShortcutKey::Letter('K') => return Err(ShortcutConflict::ReservedByApp("検索")),
            ShortcutKey::Letter('B') => {
                return Err(ShortcutConflict::ReservedByApp("サイドバーの開閉"));
            }
            ShortcutKey::Letter('N') => {
                return Err(ShortcutConflict::ReservedByApp("新しい文字起こし"));
            }
            ShortcutKey::Letter('A') => return Err(ShortcutConflict::ReservedForEditing("全選択")),
            ShortcutKey::Letter('C') => return Err(ShortcutConflict::ReservedForEditing("コピー")),
            ShortcutKey::Letter('V') => {
                return Err(ShortcutConflict::ReservedForEditing("貼り付け"));
            }
            ShortcutKey::Letter('X') => {
                return Err(ShortcutConflict::ReservedForEditing("切り取り"));
            }
            ShortcutKey::Letter('Z') => {
                return Err(ShortcutConflict::ReservedForEditing("元に戻す"));
            }
            ShortcutKey::Letter('Y') => {
                return Err(ShortcutConflict::ReservedForEditing("やり直す"));
            }
            ShortcutKey::Insert => return Err(ShortcutConflict::ReservedForEditing("コピー")),
            _ => {}
        }
    }
    if ctrl && !alt && matches!(key, ShortcutKey::Tab) {
        return Err(ShortcutConflict::ReservedByApp("セッションの切替"));
    }
    if ctrl && !alt && shift && matches!(key, ShortcutKey::Letter('Z')) {
        return Err(ShortcutConflict::ReservedForEditing("やり直す"));
    }
    if !ctrl && !alt && shift && matches!(key, ShortcutKey::Insert) {
        return Err(ShortcutConflict::ReservedForEditing("貼り付け"));
    }
    if ctrl
        && !alt
        && matches!(
            key,
            ShortcutKey::Up
                | ShortcutKey::Down
                | ShortcutKey::Left
                | ShortcutKey::Right
                | ShortcutKey::Home
                | ShortcutKey::End
        )
    {
        return Err(ShortcutConflict::ReservedForEditing("文字の選択・移動"));
    }
    if ctrl && !alt && matches!(key, ShortcutKey::Backspace | ShortcutKey::Delete) {
        return Err(ShortcutConflict::ReservedForEditing("単語の削除"));
    }
    if !ctrl && !alt && shift && matches!(key, ShortcutKey::Delete) {
        return Err(ShortcutConflict::ReservedForEditing("切り取り"));
    }
    if !ctrl && !alt {
        if shift && matches!(key, ShortcutKey::Enter) {
            return Ok(());
        }
        if matches!(key, ShortcutKey::Function(_)) {
            return Ok(());
        }
        return Err(ShortcutConflict::TypingOrNavigation);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditPlaybackKeys {
    toggle: EditShortcut,
    play_row_start: EditShortcut,
    skip_back: EditShortcut,
    skip_forward: EditShortcut,
}

impl Default for EditPlaybackKeys {
    fn default() -> Self {
        Self {
            toggle: EditShortcut::alt(ShortcutKey::Letter('P')),
            play_row_start: EditShortcut::alt(ShortcutKey::Up),
            skip_back: EditShortcut::alt(ShortcutKey::Left),
            skip_forward: EditShortcut::alt(ShortcutKey::Right),
        }
    }
}

impl EditPlaybackKeys {
    #[must_use]
    pub const fn toggle(self) -> EditShortcut {
        self.toggle
    }

    #[must_use]
    pub const fn play_row_start(self) -> EditShortcut {
        self.play_row_start
    }

    #[must_use]
    pub const fn skip_back(self) -> EditShortcut {
        self.skip_back
    }

    #[must_use]
    pub const fn skip_forward(self) -> EditShortcut {
        self.skip_forward
    }

    #[must_use]
    pub const fn get(self, action: EditPlaybackAction) -> EditShortcut {
        match action {
            EditPlaybackAction::Toggle => self.toggle,
            EditPlaybackAction::PlayRowStart => self.play_row_start,
            EditPlaybackAction::SkipBack => self.skip_back,
            EditPlaybackAction::SkipForward => self.skip_forward,
        }
    }

    #[must_use]
    pub fn action_for(self, shortcut: EditShortcut) -> Option<EditPlaybackAction> {
        EditPlaybackAction::ALL
            .into_iter()
            .find(|action| self.get(*action) == shortcut)
    }

    #[must_use]
    pub fn is_default(self) -> bool {
        self == Self::default()
    }

    pub fn set(
        self,
        action: EditPlaybackAction,
        shortcut: EditShortcut,
    ) -> Result<Self, ShortcutConflict> {
        validate_edit_shortcut(shortcut)?;
        for other in EditPlaybackAction::ALL {
            if other != action && self.get(other) == shortcut {
                return Err(ShortcutConflict::DuplicateEditAction(other));
            }
        }
        if self.get(action) == shortcut {
            return Ok(self);
        }
        let mut next = self;
        match action {
            EditPlaybackAction::Toggle => next.toggle = shortcut,
            EditPlaybackAction::PlayRowStart => next.play_row_start = shortcut,
            EditPlaybackAction::SkipBack => next.skip_back = shortcut,
            EditPlaybackAction::SkipForward => next.skip_forward = shortcut,
        }
        Ok(next)
    }

    #[must_use]
    pub fn decode_fields(raw: [Option<&str>; 4]) -> Self {
        let mut slots: [Option<EditShortcut>; 4] = [None; 4];
        for (index, text) in raw.into_iter().enumerate() {
            let Some(shortcut) = text
                .and_then(EditShortcut::parse)
                .filter(|shortcut| validate_edit_shortcut(*shortcut).is_ok())
            else {
                continue;
            };
            if !slots.iter().flatten().any(|existing| *existing == shortcut) {
                slots[index] = Some(shortcut);
            }
        }
        let defaults = Self::default();
        for (index, action) in EditPlaybackAction::ALL.into_iter().enumerate() {
            if slots[index].is_some() {
                continue;
            }
            let candidate = defaults.get(action);
            if slots
                .iter()
                .flatten()
                .any(|existing| *existing == candidate)
            {
                return defaults;
            }
            slots[index] = Some(candidate);
        }
        let [
            Some(toggle),
            Some(play_row_start),
            Some(skip_back),
            Some(skip_forward),
        ] = slots
        else {
            return defaults;
        };
        Self {
            toggle,
            play_row_start,
            skip_back,
            skip_forward,
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    fn any_action() -> EditPlaybackAction {
        match kani::any::<u8>() % 4 {
            0 => EditPlaybackAction::Toggle,
            1 => EditPlaybackAction::PlayRowStart,
            2 => EditPlaybackAction::SkipBack,
            _ => EditPlaybackAction::SkipForward,
        }
    }

    fn any_key() -> ShortcutKey {
        match kani::any::<u8>() % 18 {
            0 => ShortcutKey::Letter(char::from(b'A' + kani::any::<u8>() % 26)),
            1 => ShortcutKey::Digit(kani::any::<u8>() % 10),
            2 => ShortcutKey::Function(1 + kani::any::<u8>() % 12),
            3 => ShortcutKey::Enter,
            4 => ShortcutKey::Space,
            5 => ShortcutKey::Up,
            6 => ShortcutKey::Down,
            7 => ShortcutKey::Left,
            8 => ShortcutKey::Right,
            9 => ShortcutKey::Home,
            10 => ShortcutKey::End,
            11 => ShortcutKey::PageUp,
            12 => ShortcutKey::PageDown,
            13 => ShortcutKey::Tab,
            14 => ShortcutKey::Backspace,
            15 => ShortcutKey::Delete,
            16 => ShortcutKey::Insert,
            _ => ShortcutKey::Escape,
        }
    }

    fn assert_all_valid_and_distinct(keys: EditPlaybackKeys) {
        let toggle = keys.toggle();
        let play_row_start = keys.play_row_start();
        let skip_back = keys.skip_back();
        let skip_forward = keys.skip_forward();
        assert!(validate_edit_shortcut(toggle).is_ok());
        assert!(validate_edit_shortcut(play_row_start).is_ok());
        assert!(validate_edit_shortcut(skip_back).is_ok());
        assert!(validate_edit_shortcut(skip_forward).is_ok());
        assert!(toggle != play_row_start);
        assert!(toggle != skip_back);
        assert!(toggle != skip_forward);
        assert!(play_row_start != skip_back);
        assert!(play_row_start != skip_forward);
        assert!(skip_back != skip_forward);
    }

    #[kani::proof]
    fn default_edit_keys_are_all_valid_and_distinct() {
        assert_all_valid_and_distinct(EditPlaybackKeys::default());
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn set_always_keeps_all_four_keys_valid_and_distinct() {
        let keys = EditPlaybackKeys::default();
        let first_action = any_action();
        let first_shortcut = EditShortcut::new(kani::any(), kani::any(), kani::any(), any_key());
        let after_first = match keys.set(first_action, first_shortcut) {
            Ok(next) => next,
            Err(_) => keys,
        };
        assert_all_valid_and_distinct(after_first);
        let second_action = any_action();
        let second_shortcut = EditShortcut::new(kani::any(), kani::any(), kani::any(), any_key());
        let after_second = match after_first.set(second_action, second_shortcut) {
            Ok(next) => next,
            Err(_) => after_first,
        };
        assert_all_valid_and_distinct(after_second);
    }
}

#[cfg(test)]
#[path = "shortcuts_tests.rs"]
mod tests;
