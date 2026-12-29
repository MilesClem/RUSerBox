//! Legacy VT keyboard and mouse sequences, following foot 1.28.0.

use std::{error::Error, fmt};

use crate::Terminal;

const MAX_PASTE_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
    pub meta: bool,
}

impl Modifiers {
    fn key_parameter(self) -> u8 {
        1 + u8::from(self.shift)
            + 2 * u8::from(self.alt)
            + 4 * u8::from(self.ctrl)
            + 8 * u8::from(self.meta)
    }

    fn mouse_bits(self) -> u8 {
        4 * u8::from(self.shift) + 8 * u8::from(self.alt) + 16 * u8::from(self.ctrl)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// A character resolved by the keyboard layout, including any Shift effect.
    Character(char),
    Escape,
    Enter,
    Tab,
    Backspace,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Insert,
    Delete,
    PageUp,
    PageDown,
    Function(u8),
    Keypad(KeypadKey),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeypadKey {
    Digit(u8),
    Enter,
    Add,
    Subtract,
    Multiply,
    Divide,
    Decimal,
    Separator,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MouseTracking {
    #[default]
    Off,
    Click,
    Drag,
    Motion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

impl MouseButton {
    fn code(self) -> u8 {
        match self {
            Self::Left => 0,
            Self::Middle => 1,
            Self::Right => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelDirection {
    Up,
    Down,
    Left,
    Right,
}

impl WheelDirection {
    fn code(self) -> u8 {
        match self {
            Self::Up => 64,
            Self::Down => 65,
            Self::Left => 66,
            Self::Right => 67,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseAction {
    Press(MouseButton),
    Release(MouseButton),
    Move(Option<MouseButton>),
    Scroll(WheelDirection),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MouseEvent {
    /// Zero-based visible cell coordinates.
    pub row: usize,
    pub column: usize,
    pub action: MouseAction,
    pub modifiers: Modifiers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PasteTooLarge;

impl fmt::Display for PasteTooLarge {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("terminal paste exceeds 1 MiB")
    }
}

impl Error for PasteTooLarge {}

impl Terminal {
    pub fn encode_key(&self, key: Key, modifiers: Modifiers) -> Option<Vec<u8>> {
        let mode = self.modes();
        let parameter = modifiers.key_parameter();
        let bytes = match key {
            Key::Character(character) => character_key(character, modifiers)?,
            Key::Escape => control_key(27, parameter),
            Key::Enter => control_key(13, parameter),
            Key::Tab if parameter == 2 => b"\x1b[Z".to_vec(),
            Key::Tab => control_key(9, parameter),
            Key::Backspace => {
                let byte = if modifiers.ctrl { b'\x08' } else { b'\x7f' };
                with_alt(&[byte], modifiers.alt)
            }
            Key::Up => cursor_key('A', parameter, mode.application_cursor),
            Key::Down => cursor_key('B', parameter, mode.application_cursor),
            Key::Right => cursor_key('C', parameter, mode.application_cursor),
            Key::Left => cursor_key('D', parameter, mode.application_cursor),
            Key::Home => cursor_key('H', parameter, mode.application_cursor),
            Key::End => cursor_key('F', parameter, mode.application_cursor),
            Key::Insert => tilde_key(2, parameter),
            Key::Delete => tilde_key(3, parameter),
            Key::PageUp => tilde_key(5, parameter),
            Key::PageDown => tilde_key(6, parameter),
            Key::Function(number @ 1..=4) => {
                cursor_key(char::from(b'P' + number - 1), parameter, true)
            }
            Key::Function(number @ 5..=12) => {
                let code = [15, 17, 18, 19, 20, 21, 23, 24][usize::from(number - 5)];
                tilde_key(code, parameter)
            }
            Key::Function(_) => return None,
            Key::Keypad(key) => keypad(key, modifiers, mode.application_keypad)?,
        };
        Some(bytes)
    }

    /// Encode an explicitly requested clipboard paste with the active session mode.
    /// Excluding ESC and C1 controls keeps clipboard text inside the paste markers.
    pub fn encode_paste(&self, text: &str) -> Result<Vec<u8>, PasteTooLarge> {
        if text.len() > MAX_PASTE_BYTES {
            return Err(PasteTooLarge);
        }
        let bracketed = self.modes().bracketed_paste;
        let mut bytes = Vec::with_capacity(text.len() + if bracketed { 12 } else { 0 });
        if bracketed {
            bytes.extend_from_slice(b"\x1b[200~");
        }
        let mut characters = text.chars().peekable();
        while let Some(character) = characters.next() {
            let output = match character {
                '\r' if !bracketed => {
                    if characters.peek() == Some(&'\n') {
                        characters.next();
                    }
                    '\r'
                }
                '\n' if !bracketed => '\r',
                '\x08' | '\x7f' | '\0' if bracketed => character,
                '\t' | '\n' | '\r' | '\x0b' | '\x0c' => character,
                control if control.is_control() => continue,
                text => text,
            };
            bytes.extend_from_slice(output.encode_utf8(&mut [0; 4]).as_bytes());
        }
        if bracketed {
            bytes.extend_from_slice(b"\x1b[201~");
        }
        Ok(bytes)
    }

    pub fn encode_mouse(&self, event: MouseEvent) -> Option<Vec<u8>> {
        let modes = self.modes();
        let dimensions = self.screen().dimensions();
        if modes.mouse_tracking == MouseTracking::Off
            || event.row >= dimensions.rows()
            || event.column >= dimensions.columns()
        {
            return None;
        }

        let (button, release) = match event.action {
            MouseAction::Press(button) => (button.code(), false),
            MouseAction::Release(button) => (button.code(), true),
            MouseAction::Scroll(wheel) => (wheel.code(), false),
            MouseAction::Move(button) => {
                let tracks_move = modes.mouse_tracking == MouseTracking::Motion
                    || (modes.mouse_tracking == MouseTracking::Drag && button.is_some());
                if !tracks_move {
                    return None;
                }
                (32 + button.map_or(3, MouseButton::code), false)
            }
        };
        let button = button + event.modifiers.mouse_bits();
        let column = event.column + 1;
        let row = event.row + 1;
        if modes.sgr_mouse {
            let suffix = if release { 'm' } else { 'M' };
            return Some(format!("\x1b[<{button};{column};{row}{suffix}").into_bytes());
        }
        let button = if release { 3 } else { button };
        Some(vec![
            b'\x1b',
            b'[',
            b'M',
            32 + button,
            (32 + column).try_into().ok()?,
            (32 + row).try_into().ok()?,
        ])
    }
}

fn with_alt(bytes: &[u8], alt: bool) -> Vec<u8> {
    let mut input = Vec::with_capacity(bytes.len() + usize::from(alt));
    if alt {
        input.push(b'\x1b');
    }
    input.extend_from_slice(bytes);
    input
}

fn character_key(character: char, modifiers: Modifiers) -> Option<Vec<u8>> {
    if character.is_control() {
        return None;
    }
    let control = match character.to_ascii_uppercase() {
        ch @ '@'..='_' if modifiers.ctrl => Some(ch as u8 & 0x1f),
        ' ' | '2' if modifiers.ctrl => Some(0),
        '?' | '8' if modifiers.ctrl => Some(127),
        '3'..='7' if modifiers.ctrl => Some(character as u8 - b'3' + 27),
        _ => None,
    };
    let mut utf8 = [0; 4];
    Some(match control {
        Some(byte) => with_alt(&[byte], modifiers.alt),
        None => with_alt(character.encode_utf8(&mut utf8).as_bytes(), modifiers.alt),
    })
}

fn control_key(byte: u8, parameter: u8) -> Vec<u8> {
    match parameter {
        1 => vec![byte],
        3 => vec![b'\x1b', byte],
        _ => format!("\x1b[27;{parameter};{byte}~").into_bytes(),
    }
}

fn cursor_key(suffix: char, parameter: u8, application: bool) -> Vec<u8> {
    if parameter == 1 {
        return vec![b'\x1b', if application { b'O' } else { b'[' }, suffix as u8];
    }
    format!("\x1b[1;{parameter}{suffix}").into_bytes()
}

fn tilde_key(code: u8, parameter: u8) -> Vec<u8> {
    if parameter == 1 {
        return format!("\x1b[{code}~").into_bytes();
    }
    format!("\x1b[{code};{parameter}~").into_bytes()
}

fn keypad(key: KeypadKey, modifiers: Modifiers, application: bool) -> Option<Vec<u8>> {
    let (plain, suffix) = match key {
        KeypadKey::Digit(digit @ 0..=9) => (b'0' + digit, b'p' + digit),
        KeypadKey::Digit(_) => return None,
        KeypadKey::Enter => (b'\r', b'M'),
        KeypadKey::Add => (b'+', b'k'),
        KeypadKey::Subtract => (b'-', b'm'),
        KeypadKey::Multiply => (b'*', b'j'),
        KeypadKey::Divide => (b'/', b'o'),
        KeypadKey::Decimal => (b'.', b'n'),
        KeypadKey::Separator => (b',', b'l'),
    };
    if application {
        let parameter = modifiers.key_parameter();
        if parameter == 1 {
            return Some(vec![b'\x1b', b'O', suffix]);
        }
        return Some(format!("\x1bO{parameter}{}", char::from(suffix)).into_bytes());
    }
    Some(with_alt(&[plain], modifiers.alt))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Dimensions;

    fn terminal() -> Terminal {
        Terminal::new(Dimensions::new(40, 240).unwrap())
    }

    #[test]
    fn cursor_and_keypad_modes_are_scoped_to_the_terminal() {
        let mut first = terminal();
        let second = terminal();
        let plain = Modifiers::default();
        first.feed(b"\x1b[?1h\x1b=", |_| {});
        assert_eq!(first.encode_key(Key::Up, plain).unwrap(), b"\x1bOA");
        assert_eq!(second.encode_key(Key::Up, plain).unwrap(), b"\x1b[A");
        let five = Key::Keypad(KeypadKey::Digit(5));
        assert_eq!(first.encode_key(five, plain).unwrap(), b"\x1bOu");
        assert_eq!(second.encode_key(five, plain).unwrap(), b"5");
        first.feed(b"\x1bc", |_| {});
        assert_eq!(first.encode_key(five, plain).unwrap(), b"5");
    }

    #[test]
    fn modified_keys_follow_foot_legacy_sequences() {
        let terminal = terminal();
        let plain = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..plain
        };
        let ctrl = Modifiers {
            ctrl: true,
            ..plain
        };
        let alt_ctrl = Modifiers { alt: true, ..ctrl };
        let shift_ctrl = Modifiers {
            shift: true,
            ..ctrl
        };
        for (key, modifiers, expected) in [
            (Key::Tab, shift, &b"\x1b[Z"[..]),
            (Key::Tab, shift_ctrl, b"\x1b[27;6;9~"),
            (Key::Enter, ctrl, b"\x1b[27;5;13~"),
            (Key::Backspace, alt_ctrl, b"\x1b\x08"),
            (Key::Character('C'), ctrl, b"\x03"),
            (Key::Character('['), ctrl, b"\x1b"),
            (Key::Character(' '), ctrl, b"\0"),
            (Key::Character('中'), plain, "中".as_bytes()),
            (Key::Home, shift, b"\x1b[1;2H"),
            (Key::PageUp, alt_ctrl, b"\x1b[5;7~"),
            (Key::Function(1), plain, b"\x1bOP"),
            (Key::Function(12), alt_ctrl, b"\x1b[24;7~"),
        ] {
            assert_eq!(terminal.encode_key(key, modifiers).unwrap(), expected);
        }
        assert_eq!(terminal.encode_key(Key::Function(13), plain), None);
        assert_eq!(terminal.encode_key(Key::Character('\x1b'), plain), None);
    }

    #[test]
    fn paste_normalizes_lines_and_excludes_embedded_control_sequences() {
        let mut terminal = terminal();
        let content = "一\r\n二\n\0\x08\x7f\t\x1b[201~\u{009b}201~";
        assert_eq!(
            terminal.encode_paste(content).unwrap(),
            "一\r二\r\t[201~201~".as_bytes(),
        );
        terminal.feed(b"\x1b[?2004h", |_| {});
        assert_eq!(
            terminal.encode_paste(content).unwrap(),
            "\x1b[200~一\r\n二\n\0\x08\x7f\t[201~201~\x1b[201~".as_bytes(),
        );
        assert_eq!(
            terminal.encode_paste(&"x".repeat(MAX_PASTE_BYTES + 1)),
            Err(PasteTooLarge),
        );
    }

    #[test]
    fn sgr_click_drag_and_motion_use_current_tracking_and_cell_coordinates() {
        let mut terminal = terminal();
        let mut event = MouseEvent {
            row: 0,
            column: 2,
            action: MouseAction::Press(MouseButton::Right),
            modifiers: Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
        };
        assert_eq!(terminal.encode_mouse(event), None);
        terminal.feed(b"\x1b[?1000;1006h", |_| {});
        assert_eq!(terminal.encode_mouse(event).unwrap(), b"\x1b[<18;3;1M");
        event.action = MouseAction::Release(MouseButton::Right);
        assert_eq!(terminal.encode_mouse(event).unwrap(), b"\x1b[<18;3;1m");
        event.action = MouseAction::Move(Some(MouseButton::Left));
        assert_eq!(terminal.encode_mouse(event), None);
        terminal.feed(b"\x1b[?1002h\x1b[?1000l", |_| {});
        assert_eq!(terminal.encode_mouse(event).unwrap(), b"\x1b[<48;3;1M");
        event.action = MouseAction::Move(None);
        assert_eq!(terminal.encode_mouse(event), None);
        terminal.feed(b"\x1b[?1003h", |_| {});
        assert_eq!(terminal.encode_mouse(event).unwrap(), b"\x1b[<51;3;1M");
        event.action = MouseAction::Scroll(WheelDirection::Down);
        assert_eq!(terminal.encode_mouse(event).unwrap(), b"\x1b[<81;3;1M");
        event.column = 240;
        assert_eq!(terminal.encode_mouse(event), None);
    }

    #[test]
    fn legacy_coordinates_never_wrap_when_the_grid_is_wider_than_223_cells() {
        let mut terminal = terminal();
        terminal.feed(b"\x1b[?1000h", |_| {});
        let mut event = MouseEvent {
            row: 0,
            column: 222,
            action: MouseAction::Release(MouseButton::Left),
            modifiers: Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        };
        assert_eq!(terminal.encode_mouse(event).unwrap(), b"\x1b[M#\xff!");
        event.column += 1;
        assert_eq!(terminal.encode_mouse(event), None);
    }
}
