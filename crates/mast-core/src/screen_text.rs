//! 화면 원본 바이트를 `mast read` 가 돌려줄 텍스트 줄로 바꾼다.
//!
//! 바이트를 터미널 에뮬레이터(`vt100`)로 한 번 해석해 보이는 화면과 스크롤백을 얻는다.
//! 제어 시퀀스를 정규식으로 지우지 않는다. 입력은 보관 창의 중간에서 시작할 수 있으므로
//! 결과는 실제 화면과 다를 수 있다. 대체 화면 전환을 다시 세우지 않고, `vt100` 이 아는
//! DEC 모드가 xterm 보다 적다.
//!
//! 해석에는 마감 시각이 있다. `vt100` 은 CSI `b`(앞 글자 반복)를 인자 횟수만큼 처리하므로
//! 수십 KB 의 입력이 수억 번의 글자 처리가 될 수 있다. 입력을 작은 조각으로 나눠 조각 사이마다
//! 마감을 보고, 넘었으면 나머지를 해석하지 않고 멈춘다.

use std::num::NonZeroU16;
use std::time::Instant;

/// 해석 조각의 크기. 반복 시퀀스로 가득 찬 조각도 한 번에 오래 걸리지 않을 만큼 작다.
const CHUNK_BYTES: usize = 1024;

/// 마감 전에 해석이 끝나지 않았다. 이 입력은 그 시간 안에 줄이 되지 않는다.
#[derive(Debug, PartialEq, Eq)]
pub struct BudgetExceeded;

/// `bytes` 를 `cols`×`rows` 터미널에 그린 결과에서 마지막 최대 `max_lines` 개의 물리 행을 돌려준다.
///
/// 줄마다 제어 문자와 오른쪽 공백을 뗀다. 화면 아래쪽의 빈 행은 먼저 버리므로, 내용 뒤에 빈 화면이
/// 남아 있어도 내용의 마지막 N 행이 나온다. 가운데의 빈 행은 남긴다. 크기나 `max_lines` 가 0 이면 빈 목록이다.
/// 조각 사이에 `deadline` 을 넘었으면 [`BudgetExceeded`] 를 돌려준다.
pub fn last_screen_lines(
    bytes: &[u8],
    cols: u16,
    rows: u16,
    max_lines: usize,
    deadline: Instant,
) -> Result<Vec<String>, BudgetExceeded> {
    render(bytes, cols, rows, max_lines, deadline, CHUNK_BYTES)
}

fn render(
    bytes: &[u8],
    cols: u16,
    rows: u16,
    max_lines: usize,
    deadline: Instant,
    chunk: usize,
) -> Result<Vec<String>, BudgetExceeded> {
    let (Some(cols_nz), Some(rows_nz)) = (NonZeroU16::new(cols), NonZeroU16::new(rows)) else {
        return Ok(Vec::new());
    };
    if max_lines == 0 {
        return Ok(Vec::new());
    }
    let mut parser = vt100::Parser::new(rows_nz, cols_nz, max_lines);
    for piece in bytes.chunks(chunk) {
        if Instant::now() >= deadline {
            return Err(BudgetExceeded);
        }
        parser.process(piece);
    }
    let screen = parser.screen_mut();

    // 스크롤백은 보이는 창을 위로 밀어 한 창(rows 행)씩 읽는다. 창 offset 의 첫 행은 물리 행
    // `stored - offset` 이다. 마지막에 offset 0 으로 되돌려 실제 화면을 읽는다.
    let stored = screen.scrollback_len();
    let height = usize::from(rows);
    let mut lines = Vec::with_capacity(stored + height);
    for first in (0..stored).step_by(height) {
        screen.set_scrollback(stored - first);
        lines.extend(screen.rows(0, cols).take((stored - first).min(height)));
    }
    screen.set_scrollback(0);
    lines.extend(screen.rows(0, cols));

    for line in &mut lines {
        clean(line);
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let skip = lines.len().saturating_sub(max_lines);
    lines.drain(..skip);
    Ok(lines)
}

/// 제어 문자(C0·DEL·C1)를 없애고 오른쪽 공백을 뗀다. 같은 문자열을 제자리에서 고친다.
///
/// 제어 문자 필터는 남긴다. 이 줄은 `mast read` 를 실행한 쪽 터미널로 그대로 나가므로, 다른 탭이
/// 출력한 ESC·C1 바이트가 읽는 쪽 화면의 제어 시퀀스가 되지 않도록 막는 경계다.
fn clean(line: &mut String) {
    line.retain(|c| !c.is_control());
    let kept = line.trim_end().len();
    line.truncate(kept);
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{last_screen_lines, render, BudgetExceeded};

    /// 넉넉한 마감으로 해석한다. 마감 자체를 다루는 테스트만 마감을 직접 정한다.
    fn screen_lines(bytes: &[u8], cols: u16, rows: u16, max_lines: usize) -> Vec<String> {
        last_screen_lines(bytes, cols, rows, max_lines, Instant::now() + Duration::from_secs(60))
            .expect("a minute is enough for a test input")
    }

    fn assert_no_control(out: &[String]) {
        for line in out {
            assert!(!line.chars().any(char::is_control), "제어 문자가 남았다: {line:?}");
        }
    }

    #[test]
    fn carriage_return_overwrites_the_same_line() {
        // 진행 표시줄: CR 로 줄 앞에 돌아가 같은 줄을 덮어쓴다.
        assert_eq!(screen_lines(b"10%\r50%\r100%", 20, 5, 10), ["100%"]);
    }

    #[test]
    fn erase_and_cursor_sequences_are_applied() {
        assert_eq!(
            screen_lines(b"old text\x1b[2K\rnew\r\n\x1b[2;1Hxyz", 20, 5, 10),
            ["new", "xyz"]
        );
        assert_eq!(
            screen_lines(b"gone\x1b[2J\x1b[Hkept", 20, 5, 10),
            ["kept"]
        );
    }

    #[test]
    fn a_utf8_sequence_cut_at_the_end_is_not_shown() {
        // "나" 의 앞 두 바이트만 남은 입력: 완성되지 않은 글자는 보이지 않는다.
        let full = "가나".as_bytes();
        assert_eq!(screen_lines(&full[..5], 20, 5, 10), ["가"]);
    }

    #[test]
    fn a_utf8_sequence_cut_at_the_start_keeps_the_rest_readable() {
        // 잘린 앞 두 바이트는 대체 문자 없이 사라지고 뒤의 글자만 남는다.
        let full = "가나".as_bytes();
        let out = screen_lines(&full[1..], 20, 5, 10);
        assert_no_control(&out);
        assert_eq!(out, ["나"]);
    }

    #[test]
    fn hangul_and_wide_characters_keep_their_text_and_wrap_by_width() {
        assert_eq!(screen_lines("한글 abc".as_bytes(), 20, 5, 10), ["한글 abc"]);
        // 넓은 글자 두 개가 4칸을 채우면 다음 글자는 다음 물리 행으로 간다.
        assert_eq!(screen_lines("가나다".as_bytes(), 4, 5, 10), ["가나", "다"]);
    }

    #[test]
    fn a_long_line_becomes_one_physical_row_per_screen_width() {
        assert_eq!(screen_lines(b"abcdefghij", 4, 5, 10), ["abcd", "efgh", "ij"]);
    }

    #[test]
    fn alternate_screen_shows_only_its_own_content() {
        assert_eq!(
            screen_lines(b"main text\r\n\x1b[?1049h\x1b[Halt view", 20, 5, 10),
            ["alt view"]
        );
    }

    #[test]
    fn an_empty_screen_gives_no_lines() {
        assert!(screen_lines(b"", 80, 24, 100).is_empty());
        assert!(screen_lines(b"\x1b[2J\x1b[H", 80, 24, 100).is_empty());
    }

    #[test]
    fn asking_for_more_lines_than_the_screen_returns_everything_present() {
        assert_eq!(screen_lines(b"a\r\nb\r\nc", 10, 3, 1000), ["a", "b", "c"]);
    }

    #[test]
    fn one_line_returns_the_last_content_row() {
        assert_eq!(screen_lines(b"a\r\nb\r\nc\r\n", 10, 3, 1), ["c"]);
        assert_eq!(screen_lines(b"a\r\nb\r\nc\r\n", 10, 3, 1000), ["a", "b", "c"]);
    }

    #[test]
    fn one_line_skips_blank_rows_at_the_bottom() {
        assert_eq!(screen_lines(b"a\r\nb\r\n\r\n", 10, 5, 1), ["b"]);
    }

    #[test]
    fn zero_size_or_zero_lines_give_an_empty_result() {
        assert!(screen_lines(b"abc", 0, 24, 100).is_empty());
        assert!(screen_lines(b"abc", 80, 0, 100).is_empty());
        assert!(screen_lines(b"abc", 80, 24, 0).is_empty());
    }

    #[test]
    fn input_that_starts_inside_a_sequence_is_read_as_text() {
        // 보관 창이 CSI 중간에서 시작하면 남은 바이트는 글자로 보인다 (문서화된 한계).
        assert_eq!(screen_lines(b"31mred\r\nnext", 20, 5, 10), ["31mred", "next"]);
    }

    #[test]
    fn osc_status_queries_and_c1_bytes_leave_no_control_characters() {
        let input = b"\x1b]0;title\x07\x1b]52;c;SGVsbG8=\x07hi\x1b[6n\x1b]2;x\x1b\\ok\x07";
        let out = screen_lines(input, 20, 5, 10);
        assert_eq!(out, ["hiok"]);
        assert_no_control(&out);

        let stray = "x\u{7f}y\u{9b}z\u{85}w".as_bytes();
        assert_no_control(&screen_lines(stray, 20, 5, 10));
    }

    #[test]
    fn color_codes_are_dropped_and_only_the_text_remains() {
        assert_eq!(
            screen_lines(b"\x1b[31mred\x1b[0m plain\x1b[1;4m bold\x1b[0m", 30, 5, 10),
            ["red plain bold"]
        );
    }

    #[test]
    fn trailing_spaces_and_bottom_blank_rows_go_but_middle_blank_rows_stay() {
        assert_eq!(
            screen_lines(b"  lead   \r\n\r\nmid\r\n\r\n\r\n", 20, 10, 10),
            ["  lead", "", "mid"]
        );
    }

    #[test]
    fn lines_scrolled_off_the_screen_are_kept_within_the_limit() {
        // 높이 3 화면에서 네 줄이 밀려난다. N=5 면 밀려난 줄 두 개와 화면 세 줄이 나온다.
        let input = b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7";
        assert_eq!(screen_lines(input, 10, 3, 5), ["3", "4", "5", "6", "7"]);
        assert_eq!(
            screen_lines(input, 10, 3, 1000),
            ["1", "2", "3", "4", "5", "6", "7"]
        );
    }

    #[test]
    fn scrollback_longer_than_the_screen_is_read_in_order() {
        // 높이 2 화면이라 스크롤백은 여러 창으로 나눠 읽는다. 스크롤백은 N=10 행까지만 남는다.
        let input: String = (0..30).map(|i| format!("{i}\r\n")).collect();
        let expected: Vec<String> = (20..30).map(|i| i.to_string()).collect();
        assert_eq!(screen_lines(input.as_bytes(), 10, 2, 10), expected);
    }

    #[test]
    fn a_normal_input_inside_its_budget_gives_its_lines() {
        let deadline = Instant::now() + Duration::from_secs(60);
        assert_eq!(
            last_screen_lines(b"alpha\r\nbeta\r\n", 20, 5, 10, deadline),
            Ok(vec!["alpha".to_owned(), "beta".to_owned()])
        );
    }

    #[test]
    fn a_deadline_that_has_already_passed_is_over_budget() {
        // 마감을 지금 시각으로 두면 첫 조각 앞에서 이미 넘은 것이다. Instant 는 되돌아가지 않으므로 실제 시간에 기대지 않는다.
        let deadline = Instant::now();
        assert_eq!(last_screen_lines(b"abc", 10, 3, 10, deadline), Err(BudgetExceeded));
    }

    #[test]
    fn the_deadline_is_checked_between_pieces_not_only_before_the_first() {
        // `x` 뒤에 `CSI 65535 b` 가 1만 번 있는 80 KB 입력은 마감보다 훨씬 오래 걸린다. 마감을 50 ms 뒤로 두면
        // 첫 조각 앞의 검사는 통과하고, 그 뒤 조각 사이의 검사에서 멈춰야 한다. 검사가 첫 조각 앞에만 있으면 끝까지 해석한다.
        let input = format!("x{}", "\x1b[65535b".repeat(10_000));
        let deadline = Instant::now() + Duration::from_millis(50);
        assert_eq!(last_screen_lines(input.as_bytes(), 200, 50, 10, deadline), Err(BudgetExceeded));
    }

    #[test]
    fn splitting_the_input_into_small_chunks_gives_the_same_lines() {
        // 조각 경계가 시퀀스·UTF-8 글자 한가운데에 와도 결과가 같아야 한다.
        let inputs: [&[u8]; 4] = [
            b"10%\r50%\r100%",
            "가나다 abc\r\n\x1b[31mred\x1b[0m\r\n".as_bytes(),
            b"\x1b]0;title\x07\x1b]52;c;SGVsbG8=\x07hi\x1b[6n\x1b]2;x\x1b\\ok\x07",
            b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7",
        ];
        let deadline = Instant::now() + Duration::from_secs(60);
        for input in inputs {
            let whole = screen_lines(input, 20, 3, 10);
            for chunk in [1, 2, 5] {
                let pieces = render(input, 20, 3, 10, deadline, chunk).expect("within budget");
                assert_eq!(pieces, whole, "chunk {chunk} of {input:?}");
            }
        }
    }
}
