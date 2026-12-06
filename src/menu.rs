use crate::util;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{self, ClearType};
use crossterm::{cursor, execute, style::Print};
use std::io::{self, Write};

struct Guard;

impl Guard {
    fn enter() -> io::Result<Guard> {
        terminal::enable_raw_mode()?;
        execute!(io::stdout(), terminal::EnterAlternateScreen, cursor::Hide)?;
        Ok(Guard)
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), cursor::Show, terminal::LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

/// Pick one of `(alias, subtitle)` with a filterable list.
pub fn pick(items: &[(String, String)], title: &str) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    if !util::is_tty() {
        return numbered(items, title);
    }
    tui(items, title)
}

fn numbered(items: &[(String, String)], title: &str) -> Option<usize> {
    println!("{}", title);
    for (i, (alias, sub)) in items.iter().enumerate() {
        println!("  {:>2}) {:<18} {}", i + 1, alias, sub);
    }
    let answer = util::ask("select> ").ok()?;
    let n: usize = answer.parse().ok()?;
    if n >= 1 && n <= items.len() {
        Some(n - 1)
    } else {
        None
    }
}

fn tui(items: &[(String, String)], title: &str) -> Option<usize> {
    let _guard = Guard::enter().ok()?;
    let mut out = io::stdout();
    let mut filter = String::new();
    let mut sel = 0usize;

    loop {
        let needle = filter.to_lowercase();
        let visible: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|(_, (alias, sub))| {
                needle.is_empty()
                    || alias.to_lowercase().contains(&needle)
                    || sub.to_lowercase().contains(&needle)
            })
            .map(|(i, _)| i)
            .collect();

        if sel >= visible.len() {
            sel = visible.len().saturating_sub(1);
        }

        let mut screen = String::new();
        screen.push_str(&format!("{}\r\n", util::bold(title)));
        if filter.is_empty() {
            screen.push_str(&util::dim("type to filter · arrows to move · enter to select · esc clears · ctrl-c quits"));
            screen.push_str("\r\n\r\n");
        } else {
            screen.push_str(&format!("filter: {}\r\n\r\n", filter));
        }

        if visible.is_empty() {
            screen.push_str("  (nothing matches)\r\n");
        }

        let window = 15usize;
        let start = if sel + 1 > window { sel + 1 - window } else { 0 };
        for (row, idx) in visible.iter().enumerate().skip(start).take(window) {
            let (alias, sub) = &items[*idx];
            let text = format!("{:<18} {}", alias, sub);
            if row == sel {
                screen.push_str(&format!("> {}\r\n", util::info(&text)));
            } else {
                screen.push_str(&format!("  {}\r\n", util::dim(&text)));
            }
        }
        if visible.len() > window {
            screen.push_str(&format!("\r\n{}\r\n", util::dim(&format!("{}/{}", sel + 1, visible.len()))));
        }

        if execute!(
            out,
            terminal::Clear(ClearType::All),
            cursor::MoveTo(0, 0),
            Print(screen)
        )
        .is_err()
        {
            return None;
        }
        let _ = out.flush();

        match event::read() {
            Ok(Event::Key(k)) if k.kind == KeyEventKind::Press => {
                if k.modifiers.contains(KeyModifiers::CONTROL) {
                    if let KeyCode::Char('c') = k.code {
                        return None;
                    }
                }
                match k.code {
                    KeyCode::Enter => {
                        if let Some(&idx) = visible.get(sel) {
                            return Some(idx);
                        }
                    }
                    KeyCode::Esc => {
                        filter.clear();
                        sel = 0;
                    }
                    KeyCode::Backspace => {
                        filter.pop();
                        sel = 0;
                    }
                    KeyCode::Up => {
                        if !visible.is_empty() {
                            sel = (sel + visible.len() - 1) % visible.len();
                        }
                    }
                    KeyCode::Down => {
                        if !visible.is_empty() {
                            sel = (sel + 1) % visible.len();
                        }
                    }
                    KeyCode::Char(c) => {
                        filter.push(c);
                        sel = 0;
                    }
                    _ => {}
                }
            }
            Ok(_) => {}
            Err(_) => return None,
        }
    }
}
