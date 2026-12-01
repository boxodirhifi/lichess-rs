use super::*;

pub(super) fn app_with_board(board: VariantPosition) -> App {
    let side = board.turn();
    let mut app = App {
        proxy: None,
        renderer: None,
        window: None,
        ui: ui::UI::new(),
        board,
        live_board: None,
        live_info: None,
        side,
        mode: Mode::Local,
        cursor_pos: (0.0, 0.0),
        token: None,
        api: lichess::ApiClient::new(),
        my_username: None,
        online: OnlineState::Idle,
        challenge_opponent: String::new(),
        challenge_error: None,
        online_notice: None,
        history: Vec::new(),
        explosion: None,
        config: config::Config::default(),
        config_path: None,
    };
    app.ui.layout(800.0, 600.0);
    app
}

pub(super) fn app_from_fen(fen: &str) -> App {
    app_with_board(position_from_fen("standard", fen).expect("valid test FEN"))
}

pub(super) fn app_from_crazyhouse_fen(fen: &str) -> App {
    app_with_board(position_from_fen("crazyhouse", fen).expect("valid crazyhouse FEN"))
}

pub(super) fn app_from_atomic_fen(fen: &str) -> App {
    app_with_board(position_from_fen("atomic", fen).expect("valid atomic FEN"))
}

pub(super) fn find_move(pos: &VariantPosition, from: Square, to: Square) -> Move {
    pos.legal_moves()
        .into_iter()
        .find(|mv| mv.from() == Some(from) && mv.to() == to)
        .unwrap_or_else(|| panic!("missing legal move {from:?}-{to:?}"))
}

pub(super) fn app_with_promoting_pawn() -> App {
    app_from_fen("8/4P3/8/8/8/8/8/4K2k w - - 0 1")
}

pub(super) fn piece_counts(board: &VariantPosition) -> (u32, u32) {
    Square::ALL
        .into_iter()
        .filter_map(|sq| board.board().piece_at(sq))
        .fold((0, 0), |(white, black), piece| match piece.color {
            Color::White => (white + 1, black),
            Color::Black => (white, black + 1),
        })
}

pub(super) fn square_center(app: &App, sq: Square) -> (f32, f32) {
    let (ox, oy) = app.ui.board_offset();
    let s = app.ui.square_size();
    (
        ox + (sq.file().to_u32() as f32 + 0.5) * s,
        oy + (7.0 - sq.rank().to_u32() as f32 + 0.5) * s,
    )
}

pub(super) fn choice_center(app: &App, role: Role) -> (f32, f32) {
    let cell = app
        .ui
        .promotion_choices()
        .iter()
        .find(|c| c.role == role)
        .expect("promotion choice missing");
    (
        cell.rect.x + cell.rect.w * 0.5,
        cell.rect.y + cell.rect.h * 0.5,
    )
}

pub(super) fn text_named<'a>(
    texts: &'a [renderer::TextElement],
    needle: &str,
) -> &'a renderer::TextElement {
    texts
        .iter()
        .find(|t| t.text == needle)
        .unwrap_or_else(|| panic!("missing text {needle:?}"))
}

pub(super) fn app_with_live_game() -> App {
    let mut app = app_with_promoting_pawn();
    app.mode = Mode::Live;
    app.live_board = Some(VariantPosition::default());
    app.live_info = Some(LiveGameInfo {
        white_name: "White".to_string(),
        black_name: "Black".to_string(),
        white_rating: 1500,
        black_rating: 1600,
        white_clock: 300.0,
        black_clock: 300.0,
        side_to_move: Color::White,
        last_update: Instant::now(),
        game_over: false,
    });
    app
}

pub(super) fn play_uci(pos: &mut VariantPosition, uci: &str) {
    let mv = UciMove::from_ascii(uci.as_bytes())
        .expect("valid uci")
        .to_move(pos)
        .expect("legal move");
    pos.play_unchecked(mv);
}

pub(super) fn online_full() -> lichess::GameFull {
    lichess::GameFull {
        id: "abcd1234".to_string(),
        initial_fen: Some("startpos".to_string()),
        white: lichess::BoardPlayer {
            id: "me".to_string(),
            name: "me".to_string(),
            title: None,
            rating: Some(1500),
        },
        black: lichess::BoardPlayer {
            id: "them".to_string(),
            name: "them".to_string(),
            title: None,
            rating: Some(1600),
        },
        clock: Some(lichess::BoardClock {
            initial: 300_000,
            increment: 2_000,
        }),
        state: lichess::GameState {
            moves: String::new(),
            wtime: 300_000,
            btime: 300_000,
            status: "started".to_string(),
            winner: None,
        },
        rated: false,
    }
}

pub(super) fn online_state(moves: &str, status: &str, winner: Option<&str>) -> lichess::GameState {
    lichess::GameState {
        moves: moves.to_string(),
        wtime: 299_000,
        btime: 299_000,
        status: status.to_string(),
        winner: winner.map(str::to_string),
    }
}

pub(super) fn app_in_online_game() -> App {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.mode = Mode::Play;
    app.my_username = Some("me".to_string());
    app.on_online_full(online_full());
    app.token = Some(lichess::Token::new("s3cret"));
    app
}
