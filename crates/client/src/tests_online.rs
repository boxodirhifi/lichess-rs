use super::*;

use super::tests_common::*;

#[test]
fn online_challenge_moves_from_challenging_to_waiting() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.online = OnlineState::Challenging;
    app.on_online_challenge_created("abcd1234".to_string());
    assert!(matches!(
        app.online,
        OnlineState::WaitingAccept { ref challenge_id } if challenge_id == "abcd1234"
    ));
}

#[test]
fn a_late_challenge_created_event_does_not_interrupt_an_active_game() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.mode = Mode::Play;
    app.my_username = Some("me".to_string());
    app.on_online_full(online_full());
    app.on_online_challenge_created("abcd1234".to_string());
    assert!(matches!(app.online, OnlineState::Active(_)));
}

#[test]
fn game_full_activates_the_game_with_my_colour() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.mode = Mode::Play;
    app.my_username = Some("me".to_string());
    app.on_online_full(online_full());

    let OnlineState::Active(game) = &app.online else {
        panic!("expected Active, got a different state");
    };
    assert_eq!(game.my_color, Color::White);
    assert_eq!(game.white_rating, 1500);
    assert_eq!(game.black_name, "them");
    assert_eq!(game.white_clock, 300.0);
    assert!(!game.game_over);
    assert_eq!(
        app.online_game().map(|g| g.game_id.as_str()),
        Some("abcd1234")
    );
    assert!(app.can_select_piece(Color::White));
    assert!(!app.can_select_piece(Color::Black));
}

#[test]
fn a_terminal_stream_state_finishes_the_game_and_keeps_the_board() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.mode = Mode::Play;
    app.my_username = Some("me".to_string());
    app.on_online_full(online_full());
    app.on_online_state(online_state("e2e4 e7e5", "resign", Some("black")));

    let OnlineState::Finished(game) = &app.online else {
        panic!("expected Finished, got a different state");
    };
    assert!(game.game_over);
    assert_eq!(game.winner, Some(Color::Black));
    // The final position is still on screen and no longer playable.
    assert_eq!(
        app.online_game().map(|g| g.game_id.as_str()),
        Some("abcd1234")
    );
    assert!(!app.can_select_piece(Color::White));
    assert!(app.active_board().is_none());
}

#[test]
fn failures_keep_the_last_board_but_stop_play() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.mode = Mode::Play;
    app.my_username = Some("me".to_string());
    app.on_online_full(online_full());
    app.on_online_failed("Game stream failed".to_string());

    match &app.online {
        OnlineState::Failed { message, game } => {
            assert_eq!(message, "Game stream failed");
            assert!(game.is_some());
        }
        _ => panic!("expected Failed"),
    }
    assert!(app.online_game().is_some());
    assert!(!app.can_select_piece(Color::White));
}

#[test]
fn the_challenge_panel_opens_in_play_and_keeps_the_typed_opponent() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.challenge_opponent = "bob".to_string();
    app.open_challenge_panel();
    assert_eq!(app.mode, Mode::Play);
    assert!(app.ui.challenge_open());
    assert_eq!(app.challenge_opponent, "bob");
    // Pressing C during a live game must not replace its board with the
    // challenge panel.
    let mut active = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    active.mode = Mode::Play;
    active.my_username = Some("me".to_string());
    active.on_online_full(online_full());
    active.open_challenge_panel();
    assert!(!active.ui.challenge_open());
    assert!(matches!(active.online, OnlineState::Active(_)));
}

#[test]
fn challenge_panel_validation_and_selections_reach_the_request() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.challenge_opponent.clear();
    assert!(app.panel_challenge_request().is_err());

    app.challenge_opponent = "bad name".to_string();
    assert!(app.panel_challenge_request().is_err());

    app.challenge_opponent = "  bob  ".to_string();
    app.ui.select_challenge_clock(2);
    app.ui.select_challenge_color(1);
    let request = app.panel_challenge_request().expect("valid request");
    assert_eq!(request.username(), "bob");
    assert_eq!(request.clock_limit(), 180);
    assert_eq!(request.clock_increment(), 2);
    assert_eq!(request.color(), lichess::ChallengeColor::Black);
    assert!(!request.rated());
}

#[test]
fn challenge_keys_edit_the_opponent_field_and_cancel() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.open_challenge_panel();
    app.challenge_opponent.clear();

    assert!(app.handle_challenge_key(KeyCode::KeyB, Some("b")));
    assert!(app.handle_challenge_key(KeyCode::KeyO, Some("o")));
    assert_eq!(app.challenge_opponent, "bo");

    // Spaces, punctuation and non-ASCII are refused; `_` and `-` are not.
    assert!(app.handle_challenge_key(KeyCode::Space, Some(" !ü-")));
    assert_eq!(app.challenge_opponent, "bo-");

    assert!(app.handle_challenge_key(KeyCode::Backspace, None));
    assert_eq!(app.challenge_opponent, "bo");

    app.challenge_opponent = "a".repeat(30);
    assert!(!app.handle_challenge_key(KeyCode::KeyB, Some("b")));
    assert_eq!(app.challenge_opponent.len(), 30);

    assert!(app.handle_challenge_key(KeyCode::Escape, None));
    assert!(!app.ui.challenge_open());
    // The text survives closing and reopening.
    app.open_challenge_panel();
    assert_eq!(app.challenge_opponent.len(), 30);
}

#[test]
fn an_empty_opponent_starts_a_random_seek() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.challenge_opponent.clear();
    app.token = Some(lichess::Token::new("s3cret"));

    // The default preset is a valid rapid seek (10+0) with a random colour.
    let request = app.panel_seek_request().expect("valid default seek");
    assert_eq!(request.clock_limit(), 600);
    assert_eq!(request.clock_increment(), 0);
    assert_eq!(request.color(), lichess::ChallengeColor::Random);
    assert!(request.rated(), "pool matchmaking needs a rated seek");

    // A colour picked in the panel cannot break pool matching.
    app.ui.select_challenge_color(0);
    let request = app.panel_seek_request().expect("valid seek");
    assert_eq!(request.color(), lichess::ChallengeColor::Random);

    app.submit_challenge();
    assert!(matches!(app.online, OnlineState::Seeking));
    assert!(app.challenge_error.is_none());
    assert!(!app.ui.challenge_open());
}

#[test]
fn a_blitz_random_seek_is_rejected_before_any_worker() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.challenge_opponent.clear();
    app.token = Some(lichess::Token::new("s3cret"));
    app.open_challenge_panel();
    app.challenge_opponent.clear();
    app.ui.select_challenge_clock(0); // 1+0

    app.submit_challenge();
    assert!(matches!(app.online, OnlineState::Idle));
    let message = app.challenge_error.as_deref().unwrap_or_default();
    assert!(message.contains("rapid"), "{message}");
    assert!(app.ui.challenge_open(), "the panel stays open for a retry");
}

#[test]
fn submitting_a_challenge_validates_before_changing_state() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.open_challenge_panel();
    app.challenge_opponent = "x".to_string();
    app.handle_challenge_key(KeyCode::Enter, None);
    assert!(app.ui.challenge_open(), "invalid input keeps the panel");
    assert!(matches!(app.online, OnlineState::Idle));
    assert!(app.challenge_error.is_some());

    app.challenge_opponent = "bob".to_string();
    app.token = Some(lichess::Token::new("s3cret"));
    app.handle_challenge_key(KeyCode::Enter, None);
    assert!(!app.ui.challenge_open());
    assert!(matches!(app.online, OnlineState::Challenging));
    assert!(app.challenge_error.is_none());
    assert_eq!(
        app.token.as_ref().map(lichess::Token::as_str),
        Some("s3cret")
    );
}

#[test]
fn challenge_clicks_pick_controls_and_dismiss_outside() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.open_challenge_panel();
    app.challenge_opponent = "bob".to_string();

    let panel = app.ui.challenge_panel().expect("panel").clone();
    let center = |rect: ui::Rect| (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
    let (x, y) = center(panel.clocks[4]);
    app.handle_challenge_click(x, y);
    assert_eq!(app.ui.challenge_clock_index(), 4);
    let (x, y) = center(panel.colors[1]);
    app.handle_challenge_click(x, y);
    assert_eq!(app.ui.challenge_color_index(), 1);

    // Outside the panel dismisses it without starting anything.
    app.handle_challenge_click(0.0, 0.0);
    assert!(!app.ui.challenge_open());
    assert!(matches!(app.online, OnlineState::Idle));

    // Create submits, so the panel closes and the state advances.
    app.open_challenge_panel();
    app.token = Some(lichess::Token::new("s3cret"));
    let (x, y) = center(panel.create);
    app.handle_challenge_click(x, y);
    assert!(!app.ui.challenge_open());
    assert!(matches!(app.online, OnlineState::Challenging));
}

#[test]
fn action_buttons_exist_only_while_the_game_is_running() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.mode = Mode::Play;
    app.my_username = Some("me".to_string());
    app.on_online_full(online_full());
    app.sync_controls();
    assert_eq!(app.ui.controls().len(), 3);

    app.on_online_state(online_state("", "resign", Some("black")));
    app.sync_controls();
    assert!(app.ui.controls().is_empty());
}

#[test]
fn controls_report_an_optimistic_notice_and_ignore_finished_games() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.mode = Mode::Play;
    app.my_username = Some("me".to_string());
    app.on_online_full(online_full());
    app.token = Some(lichess::Token::new("s3cret"));

    app.send_control(ui::ControlKind::Takeback);
    assert_eq!(app.online_notice.as_deref(), Some("Takeback offer sent"));
    app.send_control(ui::ControlKind::Draw);
    assert_eq!(app.online_notice.as_deref(), Some("Draw offer sent"));

    // A finished game keeps its board but cannot send anything.
    app.on_online_state(online_state("", "resign", Some("black")));
    app.online_notice = None;
    app.send_control(ui::ControlKind::Resign);
    assert!(app.online_notice.is_none());
}

#[test]
fn a_terminal_game_state_closes_the_promotion_menu() {
    let mut app = app_in_online_game();
    // A promotion menu can be open when the terminal state arrives
    // (the click landed just before the game ended on the server).
    app.ui.open_promotion(Square::E7, Square::E8, Color::White);
    assert!(app.ui.promotion_open());

    app.on_online_state(online_state("", "resigned", Some("white")));

    assert!(
        !app.ui.promotion_open(),
        "the menu must not outlive the game"
    );
    assert!(app.ui.selected_square().is_none());
    assert!(matches!(app.online, OnlineState::Finished(_)));
}

#[test]
fn promotion_does_not_play_into_a_finished_online_game() {
    let mut app = app_in_online_game();
    {
        let game = app.online.active_mut().unwrap();
        let promo =
            position_from_fen("standard", "8/4P3/8/8/8/8/8/4K2k w - - 0 1").expect("promotion fen");
        game.board = promo.clone();
        game.server_board = promo;
        game.game_over = true; // as if the terminal state had arrived
    }
    app.ui.open_promotion(Square::E7, Square::E8, Color::White);

    app.finish_promotion(Role::Queen);

    let board = app.online_game().expect("game").board.board();
    assert!(
        board.piece_at(Square::E7).is_some(),
        "the pawn is not moved by a finished game"
    );
    assert!(
        board.piece_at(Square::E8).is_none(),
        "no queen lands on the terminal board"
    );
    assert!(app.history.is_empty());
    assert!(app.online_notice.is_none());
    assert!(!app.ui.promotion_open());
}

#[test]
fn an_accepted_takeback_rewinds_history_and_highlight() {
    let mut app = app_in_online_game();
    // White plays e4; the server echoes it and then e5 arrives.
    let mv = find_move(
        app.active_board_ref().expect("active board"),
        Square::E2,
        Square::E4,
    );
    app.apply_move(mv);
    app.on_online_state(online_state("e2e4", "started", None));
    app.on_online_state(online_state("e2e4 e7e5", "started", None));
    assert_eq!(app.history, vec!["e4", "e5"]);
    assert_eq!(app.ui.last_move(), Some((Square::E7, Square::E5)));

    // The opponent accepts a takeback: the echoed list shrinks by a ply.
    app.on_online_state(online_state("e2e4", "started", None));

    assert_eq!(
        app.history,
        vec!["e4"],
        "history must rewind with the server"
    );
    assert_eq!(
        app.ui.last_move(),
        Some((Square::E2, Square::E4)),
        "the tint follows the position the server kept"
    );
    let board = app.online_game().expect("active game").board.board();
    assert!(board.piece_at(Square::E5).is_none(), "e5 is undone");
    assert!(board.piece_at(Square::E4).is_some());
}

#[test]
fn online_moves_apply_optimistically_and_confirm_without_double_applying() {
    let mut app = app_in_online_game();
    let mv = find_move(
        app.active_board_ref().expect("active board"),
        Square::E2,
        Square::E4,
    );
    app.apply_move(mv);

    // The board advances immediately; the server has not echoed it yet.
    {
        let game = app.online_game().expect("game");
        assert!(game.board.board().piece_at(Square::E4).is_some());
        assert!(game.board.board().piece_at(Square::E2).is_none());
        assert_eq!(game.board.turn(), Color::Black);
        assert!(game
            .pending
            .as_ref()
            .is_some_and(|pending| pending.uci == "e2e4" && pending.index == 0));
        assert!(game.server_moves.is_empty());
    }
    assert_eq!(app.history, vec!["e4".to_string()]);

    // A stale frame that does not yet contain the move keeps it on screen.
    app.on_online_state(online_state("", "started", None));
    {
        let game = app.online_game().expect("game");
        assert!(game.board.board().piece_at(Square::E4).is_some());
        assert!(game.pending.is_some());
    }
    assert_eq!(app.history, vec!["e4".to_string()]);

    // The echo confirms it; the board must not advance twice and the SAN
    // must not be appended twice.
    app.on_online_state(online_state("e2e4", "started", None));
    {
        let game = app.online_game().expect("game");
        assert!(game.pending.is_none());
        assert_eq!(game.server_moves, vec!["e2e4".to_string()]);
        assert_eq!(game.board.turn(), Color::Black);
        assert_eq!(
            game.board.board().piece_at(Square::E4).map(|p| p.role),
            Some(Role::Pawn)
        );
    }
    assert_eq!(app.history, vec!["e4".to_string()]);

    // A duplicated frame changes nothing.
    app.on_online_state(online_state("e2e4", "started", None));
    assert_eq!(app.history, vec!["e4".to_string()]);
}

#[test]
fn a_confirmed_move_with_a_reply_adds_each_san_once() {
    let mut app = app_in_online_game();
    let mv = find_move(
        app.active_board_ref().expect("active board"),
        Square::E2,
        Square::E4,
    );
    app.apply_move(mv);
    app.on_online_state(online_state("e2e4 e7e5", "started", None));

    let game = app.online_game().expect("game");
    assert!(game.pending.is_none());
    assert_eq!(game.board.turn(), Color::White);
    assert_eq!(app.history, vec!["e4".to_string(), "e5".to_string()]);
}

#[test]
fn a_rejected_move_rolls_the_board_and_history_back() {
    let mut app = app_in_online_game();
    let mv = find_move(
        app.active_board_ref().expect("active board"),
        Square::E2,
        Square::E4,
    );
    app.apply_move(mv);

    // The server moved past our index with a different move: the
    // optimistic e4 never happened, so d4 is the real position.
    app.on_online_state(online_state("d2d4", "started", None));
    let game = app.online_game().expect("game");
    assert!(game.pending.is_none());
    assert!(game.board.board().piece_at(Square::E4).is_none());
    assert!(game.board.board().piece_at(Square::D4).is_some());
    assert_eq!(app.history, vec!["d4".to_string()]);
    assert_eq!(
        app.online_notice.as_deref(),
        Some("Move rejected - board restored")
    );
}

#[test]
fn a_failed_move_post_rolls_back_without_waiting_for_the_stream() {
    let mut app = app_in_online_game();
    let mv = find_move(
        app.active_board_ref().expect("active board"),
        Square::E2,
        Square::E4,
    );
    app.apply_move(mv);
    app.on_online_move_rejected("Move failed: socket closed".to_string());

    let game = app.online_game().expect("game");
    assert!(game.pending.is_none());
    assert!(game.board.board().piece_at(Square::E2).is_some());
    assert!(game.board.board().piece_at(Square::E4).is_none());
    assert!(app.history.is_empty());
    assert_eq!(
        app.online_notice.as_deref(),
        Some("Move failed: socket closed")
    );
}

#[test]
fn move_failure_notices_never_contain_the_token() {
    let mut app = app_in_online_game();
    let mv = find_move(
        app.active_board_ref().expect("active board"),
        Square::E2,
        Square::E4,
    );
    app.apply_move(mv);
    app.on_online_move_rejected("Move failed: Bearer s3cret rejected".to_string());
    let notice = app.online_notice.clone().expect("notice");
    assert!(!notice.contains("s3cret"), "{notice}");
    assert!(notice.contains("[redacted]"), "{notice}");
}

#[test]
fn online_errors_become_short_user_facing_messages() {
    let token = lichess::Token::new("s3cret");

    let invalid = lichess::Error::InvalidInput {
        field: "username",
        message: "must be 2-30 characters".into(),
    };
    assert_eq!(
        online_error("Could not challenge bob", &invalid, &token),
        "Invalid username: must be 2-30 characters"
    );

    let limited = lichess::Error::RateLimited {
        retry_after: Some(Duration::from_secs(7)),
    };
    assert_eq!(
        online_error("Move failed", &limited, &token),
        "Lichess rate limit - retry in 7 s"
    );

    let protocol = lichess::Error::Protocol("unknown outcome".into());
    assert_eq!(
        online_error("Game stream failed", &protocol, &token),
        "Lichess sent an unexpected response"
    );

    let rejected = lichess::Error::HttpStatus {
        status: 400,
        body: r#"{"error":{"global":["You must also play some games as black"]}}"#.into(),
    };
    assert_eq!(
        online_error("Could not start a random game", &rejected, &token),
        "Lichess rejected the request: You must also play some games as black"
    );
}

#[test]
fn background_online_stream_leaves_local_ui_untouched() {
    // Regression: an active online game keeps streaming in the background;
    // its reconciled tail belongs to the Play view only — it must not
    // annotate the Local board, its tint, or its history.
    let mut app = app_in_online_game();
    app.mode = Mode::Local;
    app.history.push("d4".to_string());
    app.ui.set_last_move(Some((Square::D2, Square::D4)));

    // The server advances two plies while we watch the Local board.
    app.on_online_state(online_state("e2e4 e7e5", "started", None));

    assert_eq!(
        app.active_board_ref()
            .expect("local board")
            .board()
            .piece_at(Square::E4),
        None,
        "the online tail never touches the local board, only its own state"
    );
    assert_eq!(app.ui.last_move(), Some((Square::D2, Square::D4)));
    assert_eq!(app.history, vec!["d4"]);
}

#[test]
fn background_online_game_start_leaves_local_ui_untouched() {
    // Regression: a seek can pair while the user is playing Local. Adopting
    // the new game must not clear the Local view's tint or history.
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.my_username = Some("me".to_string());
    app.mode = Mode::Local;
    app.history.push("e4".to_string());
    app.ui.set_last_move(Some((Square::E2, Square::E4)));

    app.on_online_full(online_full());

    assert!(matches!(app.online, OnlineState::Active(_)));
    assert_eq!(app.ui.last_move(), Some((Square::E2, Square::E4)));
    assert_eq!(app.history, vec!["e4"]);
}
