use super::*;

fn size(rows: u16, cols: u16) -> Size {
    Size {
        rows: rows.try_into().unwrap(),
        cols: cols.try_into().unwrap(),
    }
}

fn parser(rows: u16, cols: u16) -> vt100::Parser<Replies> {
    live(size(rows, cols))
}

fn copied(terminal: &vt100::Parser<Replies>) -> String {
    let data: Vec<_> = Snapshot::new(terminal).unicode().collect();
    assert_eq!(data.last(), Some(&0));
    String::from_utf16(&data[..data.len() - 1]).unwrap()
}

#[test]
fn full_history_evicts_oldest_and_preserves_view_during_output() {
    let mut terminal = parser(4, 32);
    let mut view = Viewport::default();
    for i in 0..100_010 {
        terminal.process(format!("\x1b[32m行 {i}\x1b[0m\r\n").as_bytes());
    }
    view.scroll(&mut terminal, 63);
    assert_eq!(terminal.screen().scrollback(), 63);
    let page = terminal.screen().contents();
    view.process(&mut terminal, b"next\r\nnext\r\nnext\r\n");
    assert_eq!(view.screen(&terminal).contents(), page);
    view.scroll(&mut terminal, 100_000);
    let top = view.screen(&terminal);
    assert_eq!(top.contents(), "行 10\n行 11\n行 12\n行 13");
    assert_eq!(top.cell(0, 0).unwrap().fgcolor(), vt100::Color::Idx(2));
    for index in [50_000, 99_935, 99_936, 99_999, 100_000, 0] {
        view.seek(&mut terminal, index);
        assert_eq!(view.range(&terminal), (index, 100_000));
        let first = if index == 100_000 {
            "next".to_owned()
        } else {
            format!("行 {}", index + 10)
        };
        assert_eq!(
            view.screen(&terminal).contents().lines().next(),
            Some(first.as_str())
        );
    }
    let all = copied(&terminal);
    assert_eq!(all.lines().count(), 100_003);
    assert!(all.starts_with("行 10\r\n行 11\r\n"));
    assert!(all.ends_with("行 100009\r\nnext\r\nnext\r\nnext"));
    assert!(!all.contains('\x1b'));
    view.resize(&mut terminal, size(8, 17));
    assert_eq!(copied(&terminal), all);
    view.scroll(&mut terminal, -100_000);
    assert_eq!(view.screen(&terminal).scrollback(), 0);
    assert!(view.screen(&terminal).contents().ends_with("next"));
    view.scroll(&mut terminal, 500);
    let first = view
        .screen(&terminal)
        .contents()
        .lines()
        .next()
        .unwrap()
        .to_owned();
    view.resize(&mut terminal, size(8, 6));
    assert!(view.screen(&terminal).contents().starts_with(&first));
}

#[test]
fn search_spans_wraps_colours_and_the_archive_boundary() {
    let mut terminal = parser(3, 8);
    let mut view = Viewport::default();
    view.process(&mut terminal, "012345中\x1b[32m文\x1b[0m123\r\n".as_bytes());
    view.process(&mut terminal, &b"log\r\n".repeat(66));
    let mut search = Search::new("中文1".into(), &terminal);
    while !search.step(&mut view, &mut terminal) {}
    assert_eq!(search.count, 1);
    assert_eq!(search.highlight, Some(((0, 6), (1, 2))));
    assert!(view.screen(&terminal).contents().contains("文123"));
    view.resize(&mut terminal, size(4, 5));
    search.restart(&terminal, 0);
    while !search.step(&mut view, &mut terminal) {}
    assert_eq!(search.highlight, Some(((0, 1), (1, 0))));
    view.bottom(&mut terminal);
    view.trim(&mut terminal);
    search.restart(&terminal, 0);
    while !search.step(&mut view, &mut terminal) {}
    assert_eq!(search.count, 0);
    assert!(search.highlight.is_none());
}

#[test]
fn search_navigates_old_and_live_hits_without_changing_output() {
    let mut terminal = parser(4, 12);
    let mut view = Viewport::default();
    view.process(&mut terminal, b"ababa\r\n");
    view.process(&mut terminal, &b"log\r\n".repeat(100));
    view.process(&mut terminal, "中文 aba".as_bytes());
    let before = copied(&terminal);
    let mut search = Search::new("aba".into(), &terminal);
    while !search.step(&mut view, &mut terminal) {}
    assert_eq!(search.count, 3);
    assert_eq!(search.highlight, Some(((3, 5), (3, 7))));
    for index in [0, 1] {
        search.restart(&terminal, index);
        while !search.step(&mut view, &mut terminal) {}
        assert_eq!(view.range(&terminal).0, 0);
        let col = 2 * index as u16;
        assert_eq!(search.highlight, Some(((0, col), (0, col + 2))));
    }
    assert_eq!(copied(&terminal), before);
    view.process(&mut terminal, b"\x1b[?1049happ");
    search.restart(&terminal, 0);
    while !search.step(&mut view, &mut terminal) {}
    assert_eq!(search.count, 0);
}

#[test]
fn ctrl_l_scrolls_output_before_the_shell_redraws_the_input() {
    for clear in ["\x1b[H\x1b[2J", "\x1b[1;1H\x1b[J", "\x1b[2J\x1b[H"] {
        let mut terminal = parser(5, 10);
        let mut view = Viewport::default();
        let history = "previous\r\n".repeat(100);
        view.process(&mut terminal, history.as_bytes());
        view.process(
            &mut terminal,
            "\x1b[32m中文123456789\x1b[0m\r\n$ abcdefghijk".as_bytes(),
        );
        let before = copied(&terminal);
        view.request_clear(terminal.screen());
        for byte in clear.bytes() {
            // Typing before a split SSH reply finishes also jumps to bottom.
            view.bottom(&mut terminal);
            view.process(&mut terminal, &[byte]);
        }
        view.process(&mut terminal, b"$ abcdefghijk");
        assert_eq!(terminal.screen().contents(), "$ abcdefghijk");
        assert_eq!(copied(&terminal), before);
        view.scroll(&mut terminal, 2);
        let screen = view.screen(&terminal);
        assert_eq!(screen.contents(), "中文123456789\n$ abcdefghijk");
        assert_eq!(screen.cell(0, 0).unwrap().fgcolor(), vt100::Color::Idx(2));
        view.bottom(&mut terminal);
        view.resize(&mut terminal, size(7, 16));
        assert_eq!(copied(&terminal), before);
    }
}

#[test]
fn ctrl_l_waits_for_a_real_clear_on_the_primary_screen() {
    let mut terminal = parser(4, 12);
    let mut view = Viewport::default();
    view.process(&mut terminal, b"one\r\ntwo\r\nthree\r\n$ ");
    view.request_clear(terminal.screen());
    view.process(&mut terminal, b"\x1b[H\x1b[2J$ ");
    assert_eq!(copied(&terminal), "one\r\ntwo\r\nthree\r\n$ ");
    view.request_clear(terminal.screen());
    view.process(&mut terminal, b"\x1b[H\x1b[2J$ ");
    assert_eq!(copied(&terminal), "one\r\ntwo\r\nthree\r\n$ ");
    view.process(&mut terminal, b"\r\n$ ");
    view.request_clear(terminal.screen());
    view.process(&mut terminal, b"echo J\x1b[J");
    assert_eq!(terminal.screen().contents(), "$ \n$ echo J");
    view.process(&mut terminal, b"\x1b[?1049hfirst\r\nsecond");
    view.request_clear(terminal.screen());
    view.process(&mut terminal, b"\x1b[H\x1b[2Japp\x1b[?1049l");
    assert_eq!(copied(&terminal), "one\r\ntwo\r\nthree\r\n$ \r\n$ echo J");
}

#[test]
fn trim_keeps_the_view_and_later_output_across_both_history_buffers() {
    for scroll in [0, 1, 17, 63, 64, 65, 150] {
        let mut terminal = parser(4, 12);
        let mut view = Viewport::default();
        let lines = (0..200).map(|n| format!("line {n}")).collect::<Vec<_>>();
        view.process(&mut terminal, lines.join("\r\n").as_bytes());
        view.scroll(&mut terminal, scroll);
        let page = view.screen(&terminal).contents();
        let kept = lines[196 - scroll as usize..].join("\r\n");
        view.process(&mut terminal, b"\x1b[?2004h\x1b[3");
        view.trim(&mut terminal);
        view.scroll(&mut terminal, 500);
        assert_eq!(view.screen(&terminal).contents(), page);
        assert_eq!(copied(&terminal), kept);
        view.process(&mut terminal, b"2m!");
        assert!(terminal.screen().bracketed_paste());
        assert_eq!(terminal.screen().cursor_position(), (3, 9));
        view.resize(&mut terminal, size(6, 9));
        assert_eq!(copied(&terminal), format!("{kept}!"));
        view.bottom(&mut terminal);
        view.trim(&mut terminal);
        assert_eq!(
            copied(&terminal),
            terminal.screen().contents().replace('\n', "\r\n")
        );
    }
}

#[test]
fn trim_does_not_rearchive_discarded_native_rows() {
    let mut terminal = parser(3, 12);
    let mut view = Viewport::default();
    view.process(&mut terminal, b"old\r\n".repeat(90).as_slice());
    view.process(&mut terminal, b"first\r\nsecond\r\nthird\r\nfourth");
    view.scroll(&mut terminal, 1);
    view.trim(&mut terminal);
    view.process(&mut terminal, &b"\r\nnext".repeat(70));
    assert_eq!(view.screen(&terminal).contents(), "first\nsecond\nthird");
    assert_eq!(
        copied(&terminal),
        format!(
            "first\r\nsecond\r\nthird\r\nfourth{}",
            "\r\nnext".repeat(70)
        )
    );
}

#[test]
fn growing_a_full_screen_app_cannot_restore_trimmed_history() {
    let mut terminal = parser(3, 12);
    let mut view = Viewport::default();
    view.process(&mut terminal, b"old\r\nold\r\nkeep\r\n1\r\n2\r\n3");
    view.scroll(&mut terminal, 1);
    view.trim(&mut terminal);
    view.process(&mut terminal, b"\x1b[?1049happ\x1b[3");
    view.resize(&mut terminal, size(8, 12));
    view.process(&mut terminal, b"2m!");
    assert_eq!(copied(&terminal), "app!");
    view.process(&mut terminal, b"\x1b[?1049l");
    assert_eq!(copied(&terminal), "keep\r\n1\r\n2\r\n3");
}

#[test]
fn trim_inside_rewrapped_history_keeps_colour_and_soft_breaks() {
    let mut terminal = parser(4, 16);
    let mut view = Viewport::default();
    let line = "中文 abcdefghijklmnopqrstuvwxyz";
    view.process(
        &mut terminal,
        format!("\x1b[31m{line}\x1b[0m\r\n").repeat(300).as_bytes(),
    );
    view.resize(&mut terminal, size(4, 9));
    view.scroll(&mut terminal, 2000);
    view.scroll(&mut terminal, -6);
    let page = view.screen(&terminal).contents();
    view.trim(&mut terminal);
    view.scroll(&mut terminal, 100);
    assert_eq!(view.screen(&terminal).contents(), page);
    assert_eq!(
        view.screen(&terminal).cell(0, 0).unwrap().fgcolor(),
        vt100::Color::Idx(1)
    );
    let expected = format!("nopqrstuvwxyz{}", format!("\r\n{line}").repeat(298));
    assert_eq!(copied(&terminal), expected);
    view.resize(&mut terminal, size(4, 32));
    assert_eq!(copied(&terminal), expected);
}

#[test]
fn archived_wraps_survive_zoom_copy_and_clear() {
    let mut terminal = parser(4, 16);
    let mut view = Viewport::default();
    let line = "中文 abcdefghijklmnopqrstuvwxyz";
    let text = format!("\x1b[31m{line}\x1b[0m\r\n\r\n").repeat(300);
    view.process(&mut terminal, text.as_bytes());
    view.process(&mut terminal, b"$ ");
    let snapshot = Snapshot::new(&terminal);
    for width in [9, 35, 16] {
        view.resize(&mut terminal, size(4, width));
        assert_eq!(
            copied(&terminal),
            format!("{}$ ", format!("{line}\r\n\r\n").repeat(300))
        );
    }
    view.scroll(&mut terminal, 2000);
    let top = view.screen(&terminal).contents();
    assert!(top.starts_with(line));
    view.scroll(&mut terminal, -1);
    assert!(
        view.screen(&terminal)
            .contents()
            .starts_with("lmnopqrstuvwxyz")
    );
    view.scroll(&mut terminal, 1);
    assert_eq!(view.screen(&terminal).contents(), top);
    view.process(&mut terminal, b"\x1b[2J\x1b[H\x1b[3");
    view.process(&mut terminal, b"Jnew");
    assert_eq!(copied(&terminal), "new");
    assert!(snapshot.unicode().count() > 8000);
}

#[test]
fn zoom_and_redock_keep_colored_history_and_input_modes() {
    let mut terminal = parser(6, 32);
    terminal.process("\x1b[?2004h\x1b[?1h\x1b[1;34m项目  README.txt\x1b[0m\r\n$ echo 123456789\r\n123456789\r\n$ ".as_bytes());
    let original = terminal.screen().contents();
    resize_screen(&mut terminal, size(3, 9));
    assert!(terminal.screen().scrollback_len() > 0);
    assert_eq!(terminal.screen().cursor_position(), (2, 2));
    resize_screen(&mut terminal, size(6, 32));
    let screen = terminal.screen();
    assert_eq!(screen.contents(), original);
    assert_eq!(screen.cursor_position(), (3, 2));
    assert!(screen.application_cursor() && screen.bracketed_paste());
    assert_eq!(screen.cell(0, 7).unwrap().fgcolor(), vt100::Color::Idx(4));
    assert!(screen.cell(0, 0).unwrap().bold());
    assert!(screen.cell(0, 0).unwrap().is_wide());
}

#[test]
fn resizing_preserves_an_edited_line_and_split_server_sequences() {
    let mut terminal = parser(4, 20);
    terminal.process(b"$ abcdefghij\x1b[5D\x1b[3");
    resize_screen(&mut terminal, size(4, 8));
    terminal.process(b"1mX\x1b[6");
    terminal.process(b"n");
    assert_eq!(terminal.screen().contents(), "$ abcdeXghij");
    assert_eq!(
        terminal.screen().cell(0, 7).unwrap().fgcolor(),
        vt100::Color::Idx(1)
    );
    assert_eq!(terminal.callbacks().bytes, b"\x1b[1;8R");
    terminal.process(b"\x1b[2;5H\r\n\xe6");
    resize_screen(&mut terminal, size(4, 20));
    terminal.process(b"\x96\x87");
    assert_eq!(terminal.screen().contents(), "$ abcdeXghij\n文");
}
