/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
use crate::i18n::{self, Lang};
use std::io::{self, IsTerminal, Write};
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Console::*;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    Up,
    Down,
    Enter,
    Escape,
    Digit(usize),
    Other,
}
pub struct Ui {
    pub lang: Lang,
    input: HANDLE,
    output: HANDLE,
    output_mode: u32,
    rich: bool,
}
impl Ui {
    pub fn t<'a>(&self, en: &'a str, ru: &'a str) -> &'a str {
        self.lang.pick(en, ru)
    }
    pub fn error(&self, msg: &str) -> String {
        i18n::backend(self.lang, msg)
    }
    pub fn new() -> Self {
        unsafe {
            let input = GetStdHandle(STD_INPUT_HANDLE);
            let output = GetStdHandle(STD_OUTPUT_HANDLE);
            let (mut a, mut b) = (0, 0);
            let rich = io::stdin().is_terminal()
                && io::stdout().is_terminal()
                && input != INVALID_HANDLE_VALUE
                && output != INVALID_HANDLE_VALUE
                && GetConsoleMode(input, &mut a) != 0
                && GetConsoleMode(output, &mut b) != 0
                && SetConsoleMode(output, b | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0;
            Self {
                lang: Lang::En,
                input,
                output,
                output_mode: b,
                rich,
            }
        }
    }

    fn key(&self, timeout: u32) -> io::Result<Option<Key>> {
        unsafe {
            if WaitForSingleObject(self.input, timeout) != WAIT_OBJECT_0 {
                return Ok(None);
            }
            let mut r: INPUT_RECORD = std::mem::zeroed();
            let mut n = 0;
            if ReadConsoleInputW(self.input, &mut r, 1, &mut n) == 0 {
                return Err(io::Error::last_os_error());
            }
            if n == 0 || u32::from(r.EventType) != KEY_EVENT {
                return Ok(Some(Key::Other));
            }
            let k = r.Event.KeyEvent;
            if k.bKeyDown == 0 {
                return Ok(Some(Key::Other));
            }
            Ok(Some(match k.wVirtualKeyCode {
                38 => Key::Up,
                40 => Key::Down,
                13 => Key::Enter,
                27 => Key::Escape,
                67 if k.dwControlKeyState & (LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED) != 0 => {
                    Key::Escape
                }
                _ => match k.uChar.UnicodeChar {
                    n @ 49..=57 => Key::Digit((n - 49) as usize),
                    _ => Key::Other,
                },
            }))
        }
    }

    fn cooked(&self, prompt: &str) -> io::Result<Option<String>> {
        print!("{prompt}");
        io::stdout().flush()?;
        let mut line = String::new();
        if io::stdin().read_line(&mut line)? == 0 {
            return Ok(None);
        }
        Ok(Some(line.trim().to_owned()))
    }
    pub fn heading(&self, title: &str) {
        if self.rich {
            print!("\x1b[2J\x1b[H\x1b[1mMyActivity\x1b[0m  /  {title}\n\n")
        } else {
            println!("\nMyActivity  /  {title}\n")
        }
    }
    pub fn choose(
        &self,
        title: &str,
        detail: &str,
        options: &[&str],
        initial: usize,
    ) -> io::Result<Option<usize>> {
        let mut selected = initial.min(options.len().saturating_sub(1));
        if self.rich {
            let _guard = InputMode::raw(self.input)?;
            loop {
                self.heading(title);
                if !detail.is_empty() {
                    println!("{detail}\n")
                }
                for (i, s) in options.iter().enumerate() {
                    if i == selected {
                        println!("  \x1b[1;36m>  {}  {s}\x1b[0m", i + 1)
                    } else {
                        println!("     {}  {s}", i + 1)
                    }
                }
                println!(
                    "\n{}",
                    self.t(
                        "Up/Down  Move   Enter  Select   Esc  Back",
                        "↑/↓ Выбор   Enter Открыть   Esc Назад"
                    )
                );
                io::stdout().flush()?;
                loop {
                    match self.key(u32::MAX)? {
                        Some(Key::Up) if !options.is_empty() => {
                            selected = (selected + options.len() - 1) % options.len();
                            break;
                        }
                        Some(Key::Down) if !options.is_empty() => {
                            selected = (selected + 1) % options.len();
                            break;
                        }
                        Some(Key::Digit(i)) if i < options.len() => return Ok(Some(i)),
                        Some(Key::Enter) if !options.is_empty() => return Ok(Some(selected)),
                        Some(Key::Escape) | None => return Ok(None),
                        _ => {}
                    }
                }
            }
        }
        self.heading(title);
        if !detail.is_empty() {
            println!("{detail}\n")
        }
        for (i, s) in options.iter().enumerate() {
            println!("  {}. {s}", i + 1)
        }
        loop {
            let Some(line) =
                self.cooked(self.t("Select a number, or 'back': ", "Номер пункта или «назад»: "))?
            else {
                return Ok(None);
            };
            match line.to_lowercase().as_str() {
                "back" | "esc" | "q" | "назад" => return Ok(None),
                "yes" | "y" | "да" | "д" if options.first() == Some(&self.t("Yes", "Да")) => {
                    return Ok(Some(0))
                }
                "no" | "n" | "нет" | "н" if options.get(1) == Some(&self.t("No", "Нет")) => {
                    return Ok(Some(1))
                }
                "" if !options.is_empty() => return Ok(Some(selected)),
                _ => {
                    if let Some(i) = line
                        .parse::<usize>()
                        .ok()
                        .and_then(|n| n.checked_sub(1))
                        .filter(|&i| i < options.len())
                    {
                        return Ok(Some(i));
                    }
                }
            }
        }
    }
    pub fn confirm(&self, title: &str, text: &str) -> io::Result<bool> {
        Ok(self.choose(title, text, &[self.t("Yes", "Да"), self.t("No", "Нет")], 1)? == Some(0))
    }
    pub fn prompt(&self, title: &str, label: &str) -> io::Result<Option<String>> {
        self.heading(title);
        self.cooked(label)
    }
    pub fn pause(&self, title: &str, text: &str) -> io::Result<()> {
        self.heading(title);
        println!("{text}\n");
        if self.rich {
            let _guard = InputMode::raw(self.input)?;
            println!(
                "{}",
                self.t(
                    "Press Enter or Esc to continue.",
                    "Нажмите Enter или Esc, чтобы продолжить."
                )
            );
            io::stdout().flush()?;
            loop {
                if matches!(self.key(u32::MAX)?, Some(Key::Enter | Key::Escape) | None) {
                    break;
                }
            }
        } else {
            let _ = self.cooked(self.t(
                "Press Enter to continue. ",
                "Нажмите Enter, чтобы продолжить. ",
            ))?;
        }
        Ok(())
    }
    pub fn progress(
        &self,
        mut job: impl FnMut(&mut dyn FnMut(&str) -> bool) -> anyhow::Result<bool>,
    ) -> anyhow::Result<bool> {
        let _guard = if self.rich {
            Some(InputMode::raw(self.input)?)
        } else {
            None
        };
        let mut last = String::new();
        job(&mut |s| {
            if !s.is_empty() && s != last {
                if self.rich {
                    self.heading(self.t("Discord connection", "Подключение Discord"));
                    println!("{s}\n\n{}", self.t("Esc  Cancel", "Esc  Отмена"));
                } else {
                    println!("{s}")
                }
                let _ = io::stdout().flush();
                last = s.to_owned();
            }
            if self.rich {
                for _ in 0..32 {
                    match self.key(0) {
                        Ok(Some(Key::Escape)) | Err(_) => return false,
                        Ok(None) => break,
                        _ => {}
                    }
                }
            }
            true
        })
    }
}
impl Drop for Ui {
    fn drop(&mut self) {
        if self.rich {
            unsafe {
                SetConsoleMode(self.output, self.output_mode);
            }
        }
    }
}
struct InputMode(HANDLE, u32);
impl InputMode {
    fn raw(handle: HANDLE) -> io::Result<Self> {
        unsafe {
            let mut mode = 0;
            if GetConsoleMode(handle, &mut mode) == 0
                || SetConsoleMode(
                    handle,
                    mode & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT),
                ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(handle, mode))
        }
    }
}
impl Drop for InputMode {
    fn drop(&mut self) {
        unsafe {
            SetConsoleMode(self.0, self.1);
        }
    }
}
