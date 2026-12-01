use super::*;

use super::tests_common::*;

#[test]
fn coordinates_render_in_both_modes() {
    let local = app_with_promoting_pawn();
    let live = app_with_live_game();

    for app in [&local, &live] {
        let texts = app.build_texts();
        for file in 0..8u8 {
            let label = ((b'a' + file) as char).to_string();
            assert!(
                texts.iter().any(|t| t.text == label),
                "missing file {label}"
            );
        }
        for rank in 0..8u8 {
            let label = ((b'1' + rank) as char).to_string();
            assert!(
                texts.iter().any(|t| t.text == label),
                "missing rank {label}"
            );
        }
    }
}

#[test]
fn coordinates_sit_inside_the_edge_squares() {
    let app = app_with_live_game();
    let texts = app.build_texts();
    let (ox, oy) = app.ui.board_offset();
    let sq = app.ui.square_size();
    let size = sq * 0.22;
    let pad = sq * 0.07;

    // Files: bottom-left corner of the first-rank squares.
    for file in 0..8u8 {
        let label = ((b'a' + file) as char).to_string();
        let t = text_named(&texts, &label);
        let sq_x = ox + file as f32 * sq;
        let sq_y = oy + 7.0 * sq;
        assert!((t.x - (sq_x + pad)).abs() < 0.001, "{label} x off");
        assert!((t.y - (sq_y + sq - pad)).abs() < 0.001, "{label} y off");
        assert!(matches!(t.align, renderer::TextAlign::Left));
    }

    // Ranks: top-right corner of the h-file squares.
    for rank in 0..8u8 {
        let label = ((b'1' + rank) as char).to_string();
        let t = text_named(&texts, &label);
        let sq_x = ox + 7.0 * sq;
        let sq_y = oy + (7.0 - rank as f32) * sq;
        assert!((t.x - (sq_x + sq - pad)).abs() < 0.001, "{label} x off");
        assert!((t.y - (sq_y + pad + size)).abs() < 0.001, "{label} y off");
        assert!(matches!(t.align, renderer::TextAlign::Right));
    }
}

#[test]
fn coordinates_contrast_with_their_square() {
    let app = app_with_live_game();
    let texts = app.build_texts();
    let (light, dark) = ui::BoardTheme::Brown.colors();
    // a1 is a dark square, so its file letter uses the light tint.
    assert_eq!(
        text_named(&texts, "a").color,
        [light[0], light[1], light[2], 1.0]
    );
    // b1 is light, so its letter uses the dark tint.
    assert_eq!(
        text_named(&texts, "b").color,
        [dark[0], dark[1], dark[2], 1.0]
    );
}

#[test]
fn switching_the_config_retints_the_board_and_coordinates() {
    let mut app = app_with_live_game();
    assert_eq!(app.config, config::Config::default());
    assert_eq!(app.ui.board_theme(), ui::BoardTheme::Brown);

    app.apply_config(config::Config {
        board: ui::BoardTheme::Wood,
        pieces: renderer::PieceSet::Leipzig,
    });

    assert_eq!(app.config.board, ui::BoardTheme::Wood);
    assert_eq!(app.ui.board_theme(), ui::BoardTheme::Wood);
    // No renderer in unit tests, so the piece swap is only recorded.
    assert_eq!(app.config.pieces, renderer::PieceSet::Leipzig);

    let texts = app.build_texts();
    let (light, dark) = ui::BoardTheme::Wood.colors();
    assert_eq!(
        text_named(&texts, "a").color,
        [light[0], light[1], light[2], 1.0]
    );
    assert_eq!(
        text_named(&texts, "b").color,
        [dark[0], dark[1], dark[2], 1.0]
    );
}

#[test]
fn player_info_sits_below_the_board() {
    let app = app_with_live_game();
    let texts = app.build_texts();
    let (_, oy) = app.ui.board_offset();
    let board_bottom = oy + app.ui.square_size() * 8.0;

    let white = text_named(&texts, "White (1500)");
    assert!(white.y >= board_bottom, "player info overlaps the board");
}

#[test]
fn every_rendered_string_lives_in_the_atlas() {
    // The glyph atlas covers printable ASCII (32..=126) only: any other
    // codepoint in a UI string renders as a gap. Walk the real
    // text-building path through every statically-built string —
    // coordinates, clocks, bars, history, control labels, notices,
    // challenge panel and end-of-game banners.
    fn assert_renderable(texts: &[renderer::TextElement]) {
        for text in texts {
            for c in text.text.chars() {
                assert!(
                    (c as u32) >= 32 && (c as u32) <= 126,
                    "unrenderable char {c:?} in {:#?}",
                    text.text
                );
            }
        }
    }

    // Local board with a move in the history.
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    let (x, y) = square_center(&app, Square::E2);
    app.handle_board_click(x, y);
    let (x, y) = square_center(&app, Square::E4);
    app.handle_board_click(x, y);
    // Spare width puts the move-history column on screen too.
    app.ui.layout(1400.0, 600.0);
    assert_renderable(&app.build_texts());

    // A finished local game renders the end-of-game banner.
    app.board = position_from_fen(
        "standard",
        "r1bqk1nr/pppp1Qpp/2n5/2b1p3/2B1P3/8/PPPP1PPP/RNB1K1NR b KQkq - 0 4",
    )
    .expect("mate fen");
    assert_renderable(&app.build_texts());

    // Spectator mode renders player bars and clocks.
    let spectator = app_with_live_game();
    assert_renderable(&spectator.build_texts());

    // An active online game renders the action row and its notices.
    let mut online = app_in_online_game();
    online.ui.set_controls_visible(true);
    online.online_notice = Some("Move rejected - board restored".to_string());
    assert_renderable(&online.build_texts());

    // The challenge panel owns the whole text pass while open.
    let mut challenger = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    challenger.open_challenge_panel();
    challenger.challenge_opponent = "Some Name".to_string();
    challenger.challenge_error =
        Some("No API token - set it in ~/.config/lichess-rs/token".to_string());
    assert_renderable(&challenger.build_texts());
}

#[test]
fn leading_side_shows_material_next_to_its_clock() {
    let mut app = app_with_live_game();
    // Black's queen and h8 rook are gone: White leads by 14.
    app.live_board = Some(
        position_from_fen(
            "standard",
            "rnb1kbn1/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQ - 0 1",
        )
        .expect("capture fen"),
    );
    // Black to move keeps White's clock frozen at its server value, so the
    // displayed text is deterministic.
    app.live_info.as_mut().expect("live info").side_to_move = Color::Black;

    let bars = app.player_bars().expect("live bars");
    // Black leads nothing; no "+N" appended to its ticking clock.
    assert!(!bars[0].clock.contains('+'));
    assert!(bars[0].captured.is_empty());
    // White's frozen clock shows the lead.
    assert_eq!(bars[1].clock, "05:00 +14");
    assert_eq!(bars[1].captured, vec![Role::Rook, Role::Queen]);

    // The texts include the decorated clock.
    let texts = app.build_texts();
    assert!(texts.iter().any(|t| t.text == "05:00 +14"));
}

#[test]
fn play_bars_carry_captures_and_advantage() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.mode = Mode::Play;
    app.my_username = Some("me".to_string());
    app.online = OnlineState::Active(Box::new(OnlineGame {
        game_id: "test".to_string(),
        initial_fen: "rnb1kbn1/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQ - 0 1".to_string(),
        board: position_from_fen(
            "standard",
            "rnb1kbn1/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQ - 0 1",
        )
        .expect("capture fen"),
        server_board: position_from_fen(
            "standard",
            "rnb1kbn1/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQ - 0 1",
        )
        .expect("capture fen"),
        server_moves: Vec::new(),
        pending: None,
        my_color: Color::White,
        white_name: "me".to_string(),
        black_name: "them".to_string(),
        white_rating: 1500,
        black_rating: 1600,
        white_clock: 300.0,
        black_clock: 300.0,
        last_update: Instant::now(),
        game_over: true,
        winner: None,
    }));

    let bars = app.player_bars().expect("play bars");
    assert_eq!(bars[0].label, "them (1600)");
    assert_eq!(bars[1].label, "me (1500) *");
    assert_eq!(bars[1].clock, "05:00 +14");
    assert!(bars[0].captured.is_empty());
    assert_eq!(bars[1].captured, vec![Role::Rook, Role::Queen]);
}

#[test]
fn local_play_has_no_player_bars() {
    let app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    assert_eq!(app.mode, Mode::Local);
    assert!(app.player_bars().is_none());
}

#[test]
fn san_history_follows_local_play() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    for sq in [
        Square::E2,
        Square::E4,
        Square::E7,
        Square::E5,
        Square::G1,
        Square::F3,
    ] {
        let (x, y) = square_center(&app, sq);
        app.handle_board_click(x, y);
    }
    assert_eq!(app.history, vec!["e4", "e5", "Nf3"]);
}

#[test]
fn move_history_panel_needs_spare_width() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    // 800x600 leaves only 160 px each side of the board: no column.
    assert!(app.history_panel().is_none());

    // 1400x800 leaves 380 px: the column opens beside the board.
    app.ui.layout(1400.0, 800.0);
    let (x, font_size) = app.history_panel().expect("wide window shows history");
    let board_right = app.ui.board_offset().0 + app.ui.square_size() * 8.0;
    assert!(x > board_right);
    assert!(font_size >= 12.0);

    // Rows pair up plies: 1. e4 e5.
    for sq in [Square::E2, Square::E4, Square::E7, Square::E5] {
        let (px, py) = square_center(&app, sq);
        app.handle_board_click(px, py);
    }
    let texts = app.build_texts();
    assert!(texts.iter().any(|t| t.text == "1. e4 e5"));
}

#[test]
fn move_history_shows_only_the_latest_plies() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.ui.layout(1400.0, 800.0);
    for i in 0..40 {
        app.history.push(format!("m{i}"));
    }
    let texts = app.build_texts();
    // 40 plies, keep the last 30: rows start at move 6.
    assert!(texts.iter().any(|t| t.text == "6. m10 m11"));
    assert!(texts.iter().any(|t| t.text == "20. m38 m39"));
    assert!(!texts.iter().any(|t| t.text.starts_with("1. m0")));
}
