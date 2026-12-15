//! `tinc cat`：基于 `winc-syntax` + `limn` 与 Tinc 主题系统的内置语法高亮查看器。
//!
//! 面向终端（TTY）时自动输出 24-bit TrueColor ANSI 语法高亮；输出到管道或重定向文件时
//! 自动退回纯文本字节流（亦可通过 `--color=always|never` 显式控制）。

use std::fmt::Write as _;
use std::io::{self, BufWriter, IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use cpui_render::Color;
use winc_config::{Config, ThemeChoice};
use winc_syntax::{Language, Token, TokenKind};

use crate::theme::{Palette, Themes};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColorMode {
    Auto,
    Always,
    Never,
}

#[derive(Debug)]
struct CatArgs {
    number_lines: bool,
    language: Option<String>,
    color: ColorMode,
    list_languages: bool,
    show_help: bool,
    files: Vec<String>,
}

/// 执行 `tinc cat` 子命令。
pub(crate) fn run(args: &[String]) -> ExitCode {
    let parsed = match parse_args(args) {
        Ok(parsed) => parsed,
        Err(msg) => {
            eprintln!("tinc cat: {msg}");
            return ExitCode::FAILURE;
        }
    };

    if parsed.show_help {
        print_help();
        return ExitCode::SUCCESS;
    }

    if parsed.list_languages {
        return list_languages();
    }

    let forced_lang = match parsed.language.as_deref() {
        Some(name) => match winc_syntax::find(name) {
            Some(lang) => Some(lang),
            None => {
                if crate::i18n::is_en() {
                    eprintln!(
                        "tinc cat: unknown language `{name}` (use `tinc cat --list-languages`)"
                    );
                } else if crate::i18n::is_zh_hant() {
                    eprintln!(
                        "tinc cat: 不支援的語言 `{name}`（可執行 `tinc cat --list-languages` 檢視列表）"
                    );
                } else {
                    eprintln!(
                        "tinc cat: 不支持的语言 `{name}`（可执行 `tinc cat --list-languages` 查看列表）"
                    );
                }
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };

    let use_color = match parsed.color {
        ColorMode::Always => true,
        ColorMode::Never => false,
        ColorMode::Auto => {
            io::stdout().is_terminal()
                && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
        }
    };

    let palette = if use_color || parsed.number_lines {
        Some(resolve_cli_palette())
    } else {
        None
    };

    let inputs: Vec<String> = if parsed.files.is_empty() {
        vec!["-".to_owned()]
    } else {
        parsed.files
    };

    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    let mut exit = ExitCode::SUCCESS;

    for input in &inputs {
        let (display_name, bytes) = if input == "-" {
            let mut buf = Vec::new();
            if let Err(err) = io::stdin().read_to_end(&mut buf) {
                eprintln!("tinc cat: stdin: {err}");
                exit = ExitCode::FAILURE;
                continue;
            }
            (String::new(), buf)
        } else {
            let path = crate::paths::expand_home(input).unwrap_or_else(|| PathBuf::from(input));
            match std::fs::read(&path) {
                Ok(buf) => (
                    path.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(input.as_str())
                        .to_owned(),
                    buf,
                ),
                Err(err) => {
                    eprintln!("tinc cat: {input}: {err}");
                    exit = ExitCode::FAILURE;
                    continue;
                }
            }
        };

        if let Err(err) = write_output(
            &mut out,
            &display_name,
            &bytes,
            forced_lang,
            use_color,
            parsed.number_lines,
            palette.as_deref(),
        ) {
            if err.kind() == io::ErrorKind::BrokenPipe {
                return ExitCode::SUCCESS;
            }
            eprintln!("tinc cat: {err}");
            return ExitCode::FAILURE;
        }
    }

    if let Err(err) = out.flush()
        && err.kind() != io::ErrorKind::BrokenPipe
    {
        eprintln!("tinc cat: {err}");
        return ExitCode::FAILURE;
    }

    exit
}

fn parse_args(args: &[String]) -> Result<CatArgs, String> {
    let mut out = CatArgs {
        number_lines: false,
        language: None,
        color: ColorMode::Auto,
        list_languages: false,
        show_help: false,
        files: Vec::new(),
    };
    let mut i = 0;
    let mut positional_only = false;

    while i < args.len() {
        let arg = args[i].as_str();
        if positional_only {
            out.files.push(arg.to_owned());
            i += 1;
            continue;
        }
        match arg {
            "--" => {
                positional_only = true;
            }
            "-h" | "--help" => {
                out.show_help = true;
            }
            "-n" | "--number" => {
                out.number_lines = true;
            }
            "-p" | "--plain" => {
                out.color = ColorMode::Never;
                out.number_lines = false;
            }
            "--list-languages" => {
                out.list_languages = true;
            }
            "-l" | "--language" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    return Err("missing value for --language".to_owned());
                };
                out.language = Some(val.clone());
            }
            "--color" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    return Err("missing value for --color (auto|always|never)".to_owned());
                };
                out.color = parse_color_mode(val)?;
            }
            _ if arg.starts_with("--language=") => {
                out.language = Some(arg["--language=".len()..].to_owned());
            }
            _ if arg.starts_with("-l=") => {
                out.language = Some(arg["-l=".len()..].to_owned());
            }
            _ if arg.starts_with("--color=") => {
                out.color = parse_color_mode(&arg["--color=".len()..])?;
            }
            "-" => {
                out.files.push("-".to_owned());
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unknown option `{arg}` (use `tinc cat --help`)"));
            }
            _ => {
                out.files.push(arg.to_owned());
            }
        }
        i += 1;
    }

    Ok(out)
}

fn parse_color_mode(val: &str) -> Result<ColorMode, String> {
    match val {
        "auto" => Ok(ColorMode::Auto),
        "always" => Ok(ColorMode::Always),
        "never" => Ok(ColorMode::Never),
        other => Err(format!(
            "invalid --color value `{other}` (expected auto, always, or never)"
        )),
    }
}

fn list_languages() -> ExitCode {
    let mut langs: Vec<&Language> = winc_syntax::languages().to_vec();
    langs.sort_by_key(|l| l.id);
    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    for lang in langs {
        let exts = lang.extensions.join(", ");
        let line = if exts.is_empty() {
            format!("{}\n", lang.id)
        } else {
            format!("{:<16} ({})\n", lang.id, exts)
        };
        if let Err(err) = out.write_all(line.as_bytes()) {
            if err.kind() == io::ErrorKind::BrokenPipe {
                return ExitCode::SUCCESS;
            }
            return ExitCode::FAILURE;
        }
    }
    let _ = out.flush();
    ExitCode::SUCCESS
}

fn print_help() {
    if crate::i18n::is_en() {
        println!(
            "Usage: tinc cat [OPTIONS] [FILE...]\n\n\
             Syntax-highlighted file viewer powered by Tinc's built-in themes and winc-syntax.\n\
             Automatically disables color when stdout is not a TTY or NO_COLOR is set.\n\n\
             Options:\n  \
             -n, --number                 Show line numbers\n  \
             -l, --language <LANG>        Override syntax language (e.g. rust, ts, py, yaml)\n  \
             --color <auto|always|never>  When to emit ANSI colors (default: auto)\n  \
             -p, --plain                  Disable colors and line numbers\n  \
             --list-languages             List all built-in supported languages\n  \
             -h, --help                   Show this help"
        );
    } else if crate::i18n::is_zh_hant() {
        println!(
            "用法: tinc cat [選項] [檔案...]\n\n\
             內建語法突顯檢視器（複用 winc-syntax 與 Tinc 佈景主題配色）。\n\
             輸出至管線或檔案、或設定 NO_COLOR 時自動關閉著色。\n\n\
             選項:\n  \
             -n, --number                 顯示行號\n  \
             -l, --language <LANG>        手動指定語言（如 rust、ts、py、yaml）\n  \
             --color <auto|always|never>  著色模式（預設 auto）\n  \
             -p, --plain                  純文字模式（關閉顏色與行號）\n  \
             --list-languages             列出全部內建支援的語言\n  \
             -h, --help                   顯示此說明"
        );
    } else {
        println!(
            "用法: tinc cat [选项] [文件...]\n\n\
             内置语法高亮查看器（复用 winc-syntax 与 Tinc 主题配色）。\n\
             输出到管道或文件、或设置 NO_COLOR 时自动关闭着色。\n\n\
             选项:\n  \
             -n, --number                 显示行号\n  \
             -l, --language <LANG>        手动指定语言（如 rust、ts、py、yaml）\n  \
             --color <auto|always|never>  着色模式（默认 auto）\n  \
             -p, --plain                  纯文本模式（关闭颜色与行号）\n  \
             --list-languages             列出全部内置支持的语言\n  \
             -h, --help                   显示此帮助"
        );
    }
}

fn resolve_cli_palette() -> Arc<Palette> {
    let config = crate::paths::config_path()
        .and_then(|path| Config::reload_from(&path).map(|(c, _)| c))
        .unwrap_or_default();
    let themes_dir = crate::paths::themes_dir();
    let (themes, _) = Themes::load(themes_dir.as_deref());
    let dark = match config.theme {
        Some(ThemeChoice::Dark) => true,
        Some(ThemeChoice::Light) => false,
        Some(ThemeChoice::Auto) | None => detect_system_dark(),
    };
    let id = if dark {
        config.dark_theme.as_deref()
    } else {
        config.light_theme.as_deref()
    };
    let idx = themes.index(dark, id);
    Arc::clone(&themes.list(dark)[idx].palette)
}

fn detect_system_dark() -> bool {
    if let Ok(val) = std::env::var("COLORFGBG")
        && let Some(bg) = val.rsplit(';').next().and_then(|s| s.parse::<u8>().ok())
    {
        return bg < 7 || bg == 8;
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("defaults")
            .args(["read", "-g", "AppleInterfaceStyle"])
            .output()
        {
            return out.status.success();
        }
    }
    true
}

fn write_output(
    out: &mut impl Write,
    file_name: &str,
    bytes: &[u8],
    forced_lang: Option<&'static Language>,
    use_color: bool,
    number_lines: bool,
    palette: Option<&Palette>,
) -> io::Result<()> {
    // 非 UTF-8 或包含 NUL 字节视为二进制文件，原样直通输出。
    if bytes.contains(&0) {
        return out.write_all(bytes);
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return out.write_all(bytes);
    };

    if !use_color && !number_lines {
        return out.write_all(bytes);
    }

    let first_line = text.lines().next().unwrap_or("");
    let language = forced_lang
        .unwrap_or_else(|| winc_syntax::detect_with_first_line(file_name, first_line));
    let rendered = render_text(text, language, use_color, number_lines, palette);
    out.write_all(rendered.as_bytes())
}

fn render_text(
    text: &str,
    language: &'static Language,
    use_color: bool,
    number_lines: bool,
    palette: Option<&Palette>,
) -> String {
    let tokens_by_line = if use_color {
        winc_syntax::highlight_block(language, text)
    } else {
        Vec::new()
    };

    let lines = split_lines_preserve_endings(text);
    let total_lines = lines.len().max(1);
    let gutter_width = total_lines.to_string().len().max(3);
    let gutter_rgb = palette.map(|p| rgb_bytes(p.gutter_text));

    let mut buf = String::with_capacity(text.len() + text.len() / 2);

    for (line_idx, (content, ending)) in lines.into_iter().enumerate() {
        if number_lines {
            let num = line_idx + 1;
            if let Some([r, g, b]) = gutter_rgb.filter(|_| use_color) {
                let _ = write!(
                    buf,
                    "\x1b[38;2;{r};{g};{b}m{num:>gutter_width$} │\x1b[0m "
                );
            } else {
                let _ = write!(buf, "{num:>gutter_width$} │ ");
            }
        }

        if let (true, Some(pal), Some(line_tokens)) =
            (use_color, palette, tokens_by_line.get(line_idx))
        {
            render_highlighted_line(&mut buf, content, line_tokens, pal);
        } else {
            buf.push_str(content);
        }
        buf.push_str(ending);
    }

    buf
}

fn split_lines_preserve_endings(text: &str) -> Vec<(&str, &str)> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            if i > start && bytes[i - 1] == b'\r' {
                lines.push((&text[start..i - 1], "\r\n"));
            } else {
                lines.push((&text[start..i], "\n"));
            }
            start = i + 1;
        }
        i += 1;
    }
    if start < bytes.len() {
        lines.push((&text[start..], ""));
    }
    lines
}

fn render_highlighted_line(buf: &mut String, line: &str, tokens: &[Token], palette: &Palette) {
    if tokens.is_empty() || line.is_empty() {
        buf.push_str(line);
        return;
    }

    let char_offsets: Vec<usize> = line
        .char_indices()
        .map(|(byte_idx, _)| byte_idx)
        .chain(std::iter::once(line.len()))
        .collect();
    let char_len = char_offsets.len() - 1;

    let mut cursor = 0usize;
    for tok in tokens {
        let start = tok.start.min(char_len);
        let end = tok.end.min(char_len);
        if end <= cursor || start >= end {
            continue;
        }
        let effective_start = start.max(cursor);
        if effective_start > cursor {
            buf.push_str(&line[char_offsets[cursor]..char_offsets[effective_start]]);
        }
        let slice = &line[char_offsets[effective_start]..char_offsets[end]];
        if tok.kind == TokenKind::Text {
            buf.push_str(slice);
        } else {
            let [r, g, b] = rgb_bytes(palette.token(tok.kind));
            match tok.kind {
                TokenKind::Strong => {
                    let _ = write!(buf, "\x1b[1;38;2;{r};{g};{b}m{slice}\x1b[0m");
                }
                TokenKind::Emphasis => {
                    let _ = write!(buf, "\x1b[3;38;2;{r};{g};{b}m{slice}\x1b[0m");
                }
                _ => {
                    let _ = write!(buf, "\x1b[38;2;{r};{g};{b}m{slice}\x1b[0m");
                }
            }
        }
        cursor = end;
    }

    if cursor < char_len {
        buf.push_str(&line[char_offsets[cursor]..]);
    }
}

fn rgb_bytes(c: Color) -> [u8; 3] {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [b(c.r), b(c.g), b(c.b)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_palette() -> Arc<Palette> {
        let (themes, _) = Themes::load(None);
        Arc::clone(&themes.list(true)[0].palette)
    }

    #[test]
    fn highlight_rust_produces_truecolor_ansi() {
        let src = "fn main() {\n    // 中文注释\n    let msg = \"hello\";\n}\n";
        let lang = winc_syntax::detect("main.rs");
        let pal = test_palette();
        let out = render_text(src, lang, true, false, Some(&pal));
        assert!(out.contains("\x1b[38;2;"), "expected ANSI TrueColor sequences");
        assert!(out.contains("中文注释"));
        assert!(out.contains("\"hello\""));
        assert!(out.ends_with('\n'));
    }

    #[test]
    fn plain_mode_outputs_unmodified_bytes() {
        let src = "fn main() {}\n";
        let mut out = Vec::new();
        write_output(&mut out, "main.rs", src.as_bytes(), None, false, false, None).unwrap();
        assert_eq!(out, src.as_bytes());
    }

    #[test]
    fn line_numbers_format_cleanly() {
        let src = "a\nb\n";
        let lang = winc_syntax::detect("a.txt");
        let out = render_text(src, lang, false, true, None);
        assert_eq!(out, "  1 │ a\n  2 │ b\n");
    }

    #[test]
    fn shebang_detects_python() {
        let src = "#!/usr/bin/env python3\ndef greet(name):\n    return f\"hi {name}\"\n";
        let lang = winc_syntax::detect_with_first_line("script", src.lines().next().unwrap());
        assert_eq!(lang.id, "python");
        let pal = test_palette();
        let out = render_text(src, lang, true, false, Some(&pal));
        assert!(out.contains("\x1b[38;2;"));
    }
}
