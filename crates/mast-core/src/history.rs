//! 일반 화면 위로 밀린 행만 보관한다. PTY 원문과 제어 시퀀스를 다시 실행하지 않는다.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::num::NonZeroU16;

use crate::osc::{OscEvent, OscScanner};
use serde::Serialize;
use vt100::capture::{BasicFormattedCaptureState, RowContents};
use vt100::{Callbacks, Parser};

const PAGE_ROWS: usize = 128;
const PAGE_BYTES: usize = 64 * 1024;
const SEGMENT_BYTES: usize = 8 * 1024 * 1024;
const SEGMENT_PAGES: usize = 512;

/// start, first, total은 세션 안의 물리 행 번호다. total은 아직 쓰지 않은 다음 행이다.
/// data에서 CR은 행 경계, 행 앞의 LF는 자동 줄바꿈이 아닌 실제 개행이다.
#[derive(Debug, Serialize)]
pub struct HistoryPage {
    pub first: u64,
    pub start: u64,
    pub total: u64,
    pub data: String,
}

#[derive(Default)]
struct Segment {
    file: Option<File>,
    pages: Vec<(u64, u32)>,
    size: usize,
}

impl Segment {
    fn push(&mut self, start: u64, data: &str) -> io::Result<()> {
        if self.file.is_none() {
            self.file = Some(tempfile::tempfile()?);
        }
        let file = self.file.as_mut().unwrap();
        file.seek(SeekFrom::Start(self.size as u64))?;
        file.write_all(data.as_bytes())?;
        self.pages.push((start, self.size as u32));
        self.size += data.len();
        Ok(())
    }

    fn read(&mut self, row: u64) -> io::Result<(u64, String)> {
        let i = self.pages.partition_point(|&(start, _)| start <= row) - 1;
        let (start, pos) = self.pages[i];
        let end = self
            .pages
            .get(i + 1)
            .map_or(self.size, |&(_, next)| next as usize);
        let file = self.file.as_mut().unwrap();
        file.seek(SeekFrom::Start(pos.into()))?;
        let mut bytes = vec![0; end - pos as usize];
        file.read_exact(&mut bytes)?;
        let data =
            String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok((start, data))
    }
}

#[derive(Default)]
pub struct Archive {
    previous: Segment,
    current: Segment,
    tail: String,
    style: BasicFormattedCaptureState,
    wide_wraps: BTreeSet<u64>,
    rows: usize,
    total: u64,
    error: Option<io::ErrorKind>,
}

impl Archive {
    // on_scroll은 오류를 반환할 수 없어 다음 읽기나 종료 때 보고한다.
    fn flush(&mut self) {
        if self.rows == 0 {
            return;
        }
        if self.current.size + self.tail.len() > SEGMENT_BYTES
            || self.current.pages.len() == SEGMENT_PAGES
        {
            self.previous = std::mem::take(&mut self.current);
        }
        if let Err(error) = self.current.push(self.total - self.rows as u64, &self.tail) {
            self.error = Some(error.kind());
        }
        self.tail.clear();
        self.rows = 0;
    }

    fn check_write(&self) -> io::Result<()> {
        self.error.map_or(Ok(()), |kind| Err(kind.into()))
    }

    pub(crate) fn page(&mut self, at: i64) -> io::Result<Option<HistoryPage>> {
        self.check_write()?;
        let total = self.total;
        let tail_start = total - self.rows as u64;
        let first = self
            .previous
            .pages
            .first()
            .or(self.current.pages.first())
            .map_or(tail_start, |&(start, _)| start);
        if first == total {
            return Ok(None);
        }
        let row = if at < 0 {
            total.saturating_add_signed(at)
        } else {
            at as u64
        }
        .clamp(first, total - 1);
        let (start, data) = if row >= tail_start {
            (tail_start, self.tail.clone())
        } else if row >= self.current.pages[0].0 {
            self.current.read(row)?
        } else {
            self.previous.read(row)?
        };
        Ok(Some(HistoryPage {
            first,
            start,
            total,
            data,
        }))
    }
}

impl Callbacks for Archive {
    fn on_scroll(&mut self, row: RowContents<'_>, alternate: bool) {
        if alternate || self.error.is_some() {
            return;
        }
        let start = self.tail.len() + usize::from(self.rows > 0);
        if self.rows > 0 {
            self.tail.push('\r');
        } else if self.total > 0 {
            // 새 페이지의 첫 행은 앞 페이지와의 줄 연결만 이어받고 색은 독립적으로 시작한다.
            row.write_formatted_basic(&mut self.tail, &mut self.style)
                .unwrap();
            self.tail.truncate(usize::from(self.tail.starts_with('\n')));
            self.style = BasicFormattedCaptureState::new();
        }
        row.write_formatted_basic(&mut self.tail, &mut self.style)
            .unwrap();
        if self.wide_wraps.remove(&self.total) && self.tail.as_bytes().get(start) == Some(&b'\n') {
            self.tail.remove(start);
        }
        self.rows += 1;
        self.total += 1;
        if self.rows >= PAGE_ROWS || self.tail.len() >= PAGE_BYTES {
            self.flush();
        }
    }
}

/// 적은 출력은 이미 replay에 있으므로 파서와 화면 격자도 만들지 않는다.
#[derive(Default)]
pub(crate) struct History {
    parser: Option<Box<Parser<Archive>>>,
    warmup: usize,
}

impl History {
    pub(crate) fn record(
        &mut self,
        bytes: &[u8],
        size: (u16, u16),
        scanner: &mut OscScanner,
        seed: impl FnOnce() -> Vec<u8>,
    ) -> (Vec<OscEvent>, u64) {
        if self.parser.is_none() {
            // 좁은 창에서는 줄바꿈 문자 없이 긴 한 줄만 출력해도 화면 밖으로 밀린다.
            let width = usize::from(size.0.clamp(2, 128));
            // ESC D·E도 줄을 내린다. 청크 끝의 ESC는 다음 바이트를 알기 전에 센다.
            let lines = bytes
                .iter()
                .enumerate()
                .filter(|&(i, &b)| {
                    matches!(b, b'\n'..=0x0c)
                        || (b == 0x1b && matches!(bytes.get(i + 1), None | Some(b'D' | b'E')))
                })
                .count();
            self.warmup += bytes.len() + lines * width;
            if self.warmup < 256 * width {
                // REP 한 번으로 수백 행이 생길 수 있다. 청크를 가로지르는 CSI도 스캐너가 판별한다.
                let mut rep = false;
                let events = scanner.scan(bytes, |_, op| rep |= op == b'b');
                if !rep {
                    return (events, 0);
                }
                let parser = self.parser(size, || {
                    let mut initial = seed();
                    initial.extend_from_slice(bytes);
                    initial
                });
                return (events, parser.callbacks().total);
            }
        }
        let parser = self.parser(size, seed);
        (Self::feed(parser, bytes, scanner), parser.callbacks().total)
    }

    fn parser(&mut self, size: (u16, u16), seed: impl FnOnce() -> Vec<u8>) -> &mut Parser<Archive> {
        let cols = NonZeroU16::new(size.0.clamp(2, 512)).unwrap();
        let rows = NonZeroU16::new(size.1.clamp(1, 200)).unwrap();
        let parser = self.parser.get_or_insert_with(|| {
            let mut parser = Parser::new_with_callbacks(rows, cols, 0, Archive::default());
            Self::feed(&mut parser, &seed(), &mut OscScanner::new());
            Box::new(parser)
        });
        if parser.screen().size() != (rows, cols) {
            parser.set_size(rows, cols);
        }
        parser
    }

    fn feed(parser: &mut Parser<Archive>, bytes: &[u8], scanner: &mut OscScanner) -> Vec<OscEvent> {
        let mut start = 0;
        let events = scanner.scan(bytes, |end, control| {
            if control == b'b' {
                return;
            }
            Self::process(parser, &bytes[start..end]);
            start = end;
            // vt100 0.18은 IND와 NEL을 건너뛴다. 원문은 그대로 두고 캡처에만 반영한다.
            if control == b'D' {
                parser.process(b"\n");
            } else if control == b'E' {
                parser.process(b"\r\n");
            } else if !parser.screen().alternate_screen() {
                let archive = parser.callbacks_mut();
                *archive = Archive {
                    total: archive.total,
                    ..Default::default()
                };
            }
        });
        Self::process(parser, &bytes[start..]);
        events
    }

    fn process(parser: &mut Parser<Archive>, bytes: &[u8]) {
        if bytes.is_ascii() {
            parser.process(bytes);
            return;
        }
        // vt100은 한 칸을 남기고 전각 문자가 넘어가면 개행으로 기록한다.
        // 제어 문자가 없는 구간에서 저절로 넘어간 행만 표시해 실제 개행을 보존한다.
        let cols = usize::from(parser.screen().size().1.get());
        let row =
            |p: &Parser<Archive>| p.callbacks().total + u64::from(p.screen().cursor_position().0);
        for run in bytes.chunk_by(|a, b| a.is_ascii() == b.is_ascii()) {
            if run[0].is_ascii() || parser.screen().alternate_screen() {
                parser.process(run);
                continue;
            }
            // 한 번에 한 행 너비 이하로 보내야 중간에 스크롤된 행도 놓치지 않는다.
            for text in run.chunks(cols) {
                let start = row(parser);
                parser.process(text);
                if row(parser) > start {
                    let first = parser.callbacks().total;
                    if start < first || !parser.screen().row_wrapped((start - first) as u16) {
                        parser.callbacks_mut().wide_wraps.insert(start + 1);
                    }
                }
            }
        }
    }

    /// 종료된 탭에는 페이지 위치와 파일만 남기고 파서와 쓰기 버퍼를 놓는다.
    pub(crate) fn finish(&mut self) -> io::Result<Option<Archive>> {
        let Some(mut parser) = self.parser.take() else {
            return Ok(None);
        };
        let mut archive = std::mem::take(parser.callbacks_mut());
        archive.flush();
        archive.check_write()?;
        if archive.current.pages.is_empty() {
            return Ok(None);
        }
        archive.tail = String::new();
        archive.wide_wraps.clear();
        Ok(Some(archive))
    }

    pub(crate) fn page(&mut self, at: i64) -> io::Result<Option<HistoryPage>> {
        match &mut self.parser {
            Some(parser) => parser.callbacks_mut().page(at),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(n: usize) -> Vec<u8> {
        (0..n)
            .map(|i| format!("line-{i}\r\n"))
            .collect::<String>()
            .into_bytes()
    }

    fn capture() -> Parser<Archive> {
        Parser::new_with_callbacks(
            3.try_into().unwrap(),
            20.try_into().unwrap(),
            0,
            Archive::default(),
        )
    }

    #[test]
    fn cold_tabs_reuse_replay_and_recover_only_rows_above_the_screen() {
        let mut history = History::default();
        let seed = numbered(80);
        history.record(&seed, (20, 3), &mut OscScanner::new(), || {
            panic!("short tab")
        });
        assert!(history.parser.is_none());
        history.record(&numbered(300), (20, 3), &mut OscScanner::new(), || seed);
        let first = history.page(0).unwrap().unwrap();
        assert_eq!(first.total, 378);
        assert_eq!(first.data.split('\r').count(), PAGE_ROWS);
        assert!(first.data.starts_with("line-0\r\nline-1\r"));
        let last = history.page(-1).unwrap().unwrap();
        assert!(last.data.ends_with("line-297"));
        assert_eq!(history.page(-251).unwrap().unwrap().start, 0);
        assert_eq!(history.page(-250).unwrap().unwrap().start, 128);
    }

    #[test]
    fn styles_and_soft_wraps_survive_a_page_boundary_without_osc_or_alt_output() {
        let mut parser = capture();
        parser.process(&numbered(127));
        parser.process(b"\x1b[31m12345678901234567890red\x1b[0m\r\n\x1b]52;c;secret\x07");
        parser.process(b"\x1b[?1049hhidden\r\nhidden\r\nhidden\r\nhidden\r\n\x1b[?1049l");
        parser.process("한글\r\none\r\ntwo\r\n".as_bytes());
        let page = parser.callbacks_mut().page(128).unwrap().unwrap();
        assert_eq!(page.start, 128);
        assert_eq!(page.data, "\x1b[31mred\r\n\x1b[m한글");
    }

    #[test]
    fn wide_wraps_survive_split_utf8_and_pages_without_joining_real_newlines() {
        for chunk in [1, 4, 73, 4096] {
            let mut p = capture();
            let mut scanner = OscScanner::new();
            let input = "1234567890123456789한글\r\n1234567890123456789\r\n한글\r\n";
            for bytes in [numbered(127), input.as_bytes().to_vec(), numbered(12)]
                .concat()
                .chunks(chunk)
            {
                History::feed(&mut p, bytes, &mut scanner);
            }
            let page = p.callbacks_mut().page(128).unwrap().unwrap();
            assert!(
                page.data
                    .starts_with("한글\r\n1234567890123456789\r\n한글\r\n"),
                "{chunk}: {:?}",
                page.data
            );
            assert!(p.callbacks().wide_wraps.is_empty());
        }
    }

    #[test]
    fn finish_retains_an_incomplete_first_page_after_screen_redraws() {
        let mut history = History::default();
        let mut scanner = OscScanner::new();
        let input = [numbered(10), b"\rloading".repeat(150_000)].concat();
        history.record(&input, (20, 3), &mut scanner, Vec::new);
        let mut archive = history.finish().unwrap().unwrap();
        assert_eq!(
            archive.page(0).unwrap().unwrap().data.as_bytes(),
            numbered(8).strip_suffix(b"\r\n").unwrap()
        );
        assert_eq!(archive.tail.capacity(), 0);
    }

    #[test]
    fn a_failed_page_write_is_reported_until_reset() {
        let mut history = History::default();
        let size = (80, 3);
        let file = tempfile::NamedTempFile::new().unwrap();
        let parser = history.parser(size, || b"line\r\n".to_vec());
        parser.callbacks_mut().current.file = Some(File::open(file.path()).unwrap());
        parser.process(&numbered(140));
        assert!(history.page(0).is_err());
        history.record(b"\x1b[3J", size, &mut OscScanner::new(), Vec::new);
        assert!(history.page(0).unwrap().is_none());
    }

    #[test]
    fn a_split_repeat_command_can_fill_the_archive_before_warmup() {
        let input = b"a\x1b[65535b";
        for split in [0, 4, input.len() - 1] {
            let mut h = History::default();
            let mut osc = OscScanner::new();
            h.record(&input[..split], (80, 24), &mut osc, Vec::new);
            let (_, end) = h.record(&input[split..], (80, 24), &mut osc, || {
                input[..split].to_vec()
            });
            assert_eq!(end, 796);
            let page = h.page(0).unwrap().unwrap();
            assert_eq!(page.total, end);
            assert!(page.data.starts_with(&"a".repeat(80)));
        }
    }

    #[test]
    fn line_motion_without_lf_starts_capture_even_across_reads() {
        for eol in ["\x1bE", "\r\x1bD", "\r\x0b", "\r\x0c"] {
            let mut history = History::default();
            let mut osc = OscScanner::new();
            let input: String = (0..800).map(|n| format!("L{n:04}{eol}")).collect();
            for (i, byte) in input.as_bytes().iter().enumerate() {
                history.record(std::slice::from_ref(byte), (80, 24), &mut osc, || {
                    input.as_bytes()[..i].to_vec()
                });
            }
            let page = history.page(0).unwrap().unwrap();
            assert_eq!(page.total, 777, "{eol:?}");
            assert!(page.data.starts_with("L0000\r\nL0001"), "{eol:?}");
        }
    }

    #[test]
    fn reset_drops_old_files_at_the_exact_byte_even_across_reads() {
        let mut h = History::default();
        let mut osc = crate::osc::OscScanner::new();
        for bytes in [
            &numbered(300)[..],
            b"old\r\n\x1b[3",
            b"J\x1b[2J\x1b[Hnew\r\na\r\nb\r\n",
        ] {
            h.record(bytes, (20, 3), &mut osc, Vec::new);
        }
        let first = h.page(0).unwrap().unwrap();
        assert!(first.first > 200);
        assert_eq!(first.data.trim(), "new");
        h.record(b"\x1bc", (20, 3), &mut osc, Vec::new);
        assert!(h.page(0).unwrap().is_none());
    }

    #[test]
    fn clears_in_one_read_follow_the_active_screen() {
        let mut h = History::default();
        let mut osc = OscScanner::new();
        h.record(&numbered(300), (20, 3), &mut osc, Vec::new);
        let chunk = b"\x1b[03J\x1b[2J\x1b[Hkeep\r\n1\r\n2\r\n\x1b[?1049h\x1b[3J\x1b[?1049l";
        h.record(chunk, (20, 3), &mut osc, Vec::new);
        assert_eq!(h.page(0).unwrap().unwrap().data.trim(), "keep");
    }

    #[test]
    fn short_columns_archive_unbroken_output_before_the_live_buffer_overflows() {
        let mut h = History::default();
        h.record(&[b'x'; 6000], (10, 3), &mut OscScanner::new(), Vec::new);
        let page = h.page(0).unwrap().unwrap();
        assert_eq!(page.total, 597);
        assert_eq!(page.data.split('\r').next(), Some("xxxxxxxxxx"));
    }

    #[test]
    fn rotation_evicts_only_the_old_segment_and_seeks_stay_correct() {
        let mut p = capture();
        let n = (SEGMENT_PAGES * 2 + 2) * PAGE_ROWS;
        p.process(&numbered(n));
        let a = p.callbacks_mut();
        let first = a.page(0).unwrap().unwrap();
        assert_eq!(first.first, (SEGMENT_PAGES * PAGE_ROWS) as u64);
        assert!(first.data.starts_with(&format!("\nline-{}\r", first.first)));
        assert!(a
            .page(-1)
            .unwrap()
            .unwrap()
            .data
            .ends_with(&format!("line-{}", n - 3)));
        let middle = a.page((n - 2 * PAGE_ROWS) as i64).unwrap().unwrap();
        assert!(middle
            .data
            .starts_with(&format!("\nline-{}\r", n - 2 * PAGE_ROWS)));
        assert_eq!(a.previous.pages.len(), SEGMENT_PAGES);
    }
}
