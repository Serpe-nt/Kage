//! Undoing the content codings of a response (spec §9, F643).
//!
//! A site names how it packed a body in `Content-Encoding`, and a browser
//! unpacks it: whatever the case the names are written in, under the old
//! name `x-gzip`, and several codings, named in one line or in more, from
//! the last one back to the first. wreq undoes one coding named exactly, so
//! Kage's clients leave the body to this module: [`note`] reads the names
//! as soon as a response is there, and [`read`] undoes them.
//!
//! A body whose codings are not all known is left as it came, with the
//! headers that say so.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use async_compression::tokio::bufread::{
    BrotliDecoder, DeflateDecoder, GzipDecoder, ZlibDecoder, ZstdDecoder,
};
use bytes::{Buf, Bytes, BytesMut};
use http::header::{
    ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_LENGTH, HeaderMap, HeaderValue, RANGE,
};
use http::{Method, StatusCode, Version};
use http_body_util::BodyExt;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader, ReadBuf};

/// The most codings of one body that are undone.
const MOST_CODINGS: usize = 5;

/// Bytes unpacked at once.
const BUFFER: usize = 16 * 1024;

/// What a coding that is not the last to be undone may unpack to beyond
/// twice the body's cap: a coded body is hardly ever longer than what it
/// holds.
const BETWEEN_CODINGS: u64 = 64 * 1024;

/// One layer of a body on its way to the bytes the site meant.
type Reader<'a> = Box<dyn AsyncBufRead + Send + Unpin + 'a>;

/// A content coding Kage undoes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Coding {
    Gzip,
    Deflate,
    Brotli,
    Zstd,
}

/// The codings of a response's body in the order they were applied, kept in
/// its extensions.
#[derive(Debug, Clone)]
struct Applied(Vec<Coding>);

/// The length an answer of HTTP/2 gave its body, kept there too.
#[derive(Debug, Clone, Copy)]
struct Announced(u64);

impl Coding {
    /// Every name a coding goes by, in lower case.
    const NAMES: [(&'static [u8], Self); 5] = [
        (b"gzip", Self::Gzip),
        (b"x-gzip", Self::Gzip),
        (b"deflate", Self::Deflate),
        (b"br", Self::Brotli),
        (b"zstd", Self::Zstd),
    ];

    fn named(name: &[u8]) -> Option<Self> {
        Self::NAMES
            .into_iter()
            .find_map(|(known, coding)| name.eq_ignore_ascii_case(known).then_some(coding))
    }

    /// `reader` with this coding undone.
    async fn undone(self, mut reader: Reader<'_>) -> io::Result<Reader<'_>> {
        Ok(match self {
            // The browsers read the first member of a gzip file and no more.
            Self::Gzip => buffered(GzipDecoder::new(reader)),
            Self::Brotli => buffered(BrotliDecoder::new(reader)),
            Self::Zstd => {
                let mut decoder = ZstdDecoder::new(reader);
                decoder.multiple_members(true);
                buffered(decoder)
            }
            Self::Deflate => {
                // The name means zlib's format; some servers send the bare
                // one, and the browsers read both.
                let mut start = Vec::with_capacity(2);
                AsyncReadExt::take(&mut reader, 2)
                    .read_to_end(&mut start)
                    .await?;
                let zlib = begins_as_zlib(&start);
                let whole = AsyncReadExt::chain(io::Cursor::new(start), reader);
                if zlib {
                    buffered(ZlibDecoder::new(whole))
                } else {
                    buffered(DeflateDecoder::new(whole))
                }
            }
        })
    }
}

fn buffered<'a>(decoder: impl AsyncRead + Send + Unpin + 'a) -> Reader<'a> {
    Box::new(BufReader::with_capacity(BUFFER, decoder))
}

/// Whether a deflated body begins with the header of zlib's format (RFC
/// 1950, 2.2).
fn begins_as_zlib(start: &[u8]) -> bool {
    matches!(start, [method, flags]
        if method & 0x0f == 8 && u16::from_be_bytes([*method, *flags]).is_multiple_of(31))
}

/// The codings the headers name, in the order they were applied; `None`
/// where there is none, or one that is not known.
fn named_in(headers: &HeaderMap) -> Option<Vec<Coding>> {
    let mut codings = Vec::new();
    for value in headers.get_all(CONTENT_ENCODING) {
        for name in value.as_bytes().split(|byte| *byte == b',') {
            let name = name.trim_ascii();
            if !name.is_empty() && !name.eq_ignore_ascii_case(b"identity") {
                codings.push(Coding::named(name)?);
            }
        }
    }
    (1..=MOST_CODINGS)
        .contains(&codings.len())
        .then_some(codings)
}

/// Asks for a part of a resource uncoded: a part of a coded body cannot be
/// undone.
pub(crate) fn ask_for_parts_uncoded(headers: &mut HeaderMap) {
    if headers.contains_key(RANGE) {
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    }
}

/// The length an answer of HTTP/2 gives the body that follows it. One of
/// HTTP/1.1 is held against its own by the client.
fn announced(response: &wreq::Response) -> Option<Announced> {
    let without_body = matches!(
        response.status(),
        StatusCode::NO_CONTENT | StatusCode::NOT_MODIFIED
    );
    if response.version() != Version::HTTP_2 || without_body {
        return None;
    }
    let length = response.headers().get(CONTENT_LENGTH)?.to_str().ok()?;
    length.trim().parse().ok().map(Announced)
}

/// Notes what [`read`] needs of the headers: the codings it will undo and
/// the length the body has on the wire. The headers that describe the coded
/// body go, as they do not describe the one the caller gets. The answer to a
/// `HEAD` has none to undo, and keeps them: they are what was asked for.
pub(crate) fn note(response: &mut wreq::Response, method: &Method) {
    if *method == Method::HEAD {
        return;
    }
    if let Some(length) = announced(response) {
        response.extensions_mut().insert(length);
    }
    if let Some(codings) = named_in(response.headers()) {
        response.headers_mut().remove(CONTENT_ENCODING);
        response.headers_mut().remove(CONTENT_LENGTH);
        response.extensions_mut().insert(Applied(codings));
    }
}

/// Reads a body up to `cap` bytes, its codings undone. The flag says whether
/// more was there.
///
/// # Errors
///
/// Fails when the transfer does, with a [`wreq::Error`] inside, when it ends
/// before the length the answer gave (F642), and when the body is not coded
/// as it says.
pub(crate) async fn read(response: wreq::Response, cap: usize) -> io::Result<(Bytes, bool)> {
    let codings = response
        .extensions()
        .get::<Applied>()
        .map(|Applied(codings)| codings.clone())
        .unwrap_or_default();
    unpacked(&mut Source::new(response), &codings, cap).await
}

async fn unpacked(
    source: &mut (impl AsyncBufRead + Send + Unpin),
    codings: &[Coding],
    cap: usize,
) -> io::Result<(Bytes, bool)> {
    let mut codings = codings.iter().rev();
    let Some(last) = codings.next() else {
        return up_to(source, cap).await;
    };
    // No body at all is not a coded one that broke off.
    if source.fill_buf().await?.is_empty() {
        return Ok((Bytes::new(), false));
    }
    let (body, truncated) = {
        let mut reader = last.undone(Box::new(&mut *source)).await?;
        for coding in codings {
            let most = u64::try_from(cap)
                .unwrap_or(u64::MAX)
                .saturating_mul(2)
                .saturating_add(BETWEEN_CODINGS);
            reader = coding.undone(Box::new(reader.take(most))).await?;
        }
        up_to(&mut reader, cap).await?
    };
    if truncated {
        return Ok((body, true));
    }
    // What follows the coded body is no part of it, but the transfer is over
    // only behind it, and may fail until then.
    let mut left = cap;
    loop {
        let more = source.fill_buf().await?.len();
        if more == 0 || more > left {
            return Ok((body, false));
        }
        source.consume(more);
        left -= more;
    }
}

/// Reads up to `cap` bytes, and whether more was there.
async fn up_to(
    reader: &mut (impl AsyncBufRead + Send + Unpin),
    cap: usize,
) -> io::Result<(Bytes, bool)> {
    let mut body = BytesMut::new();
    loop {
        let data = reader.fill_buf().await?;
        if data.is_empty() {
            return Ok((body.freeze(), false));
        }
        let room = cap - body.len();
        if data.len() > room {
            body.extend_from_slice(&data[..room]);
            return Ok((body.freeze(), true));
        }
        body.extend_from_slice(data);
        let read = data.len();
        reader.consume(read);
    }
}

/// A response's body as it comes off the wire. Dropping it abandons the rest
/// of the transfer.
struct Source {
    body: Pin<Box<wreq::Response>>,
    chunk: Bytes,
    over: bool,
    /// Bytes that are still to come by the length the answer gave.
    owed: u64,
}

impl Source {
    fn new(response: wreq::Response) -> Self {
        let owed = response
            .extensions()
            .get::<Announced>()
            .map_or(0, |Announced(length)| *length);
        Self {
            owed,
            body: Box::pin(response),
            chunk: Bytes::new(),
            over: false,
        }
    }
}

impl AsyncBufRead for Source {
    fn poll_fill_buf(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<&[u8]>> {
        let this = self.get_mut();
        while this.chunk.is_empty() && !this.over {
            match ready!(Pin::new(&mut this.body.frame()).poll(cx)) {
                Some(Ok(frame)) => {
                    // Trailers carry no content.
                    if let Ok(data) = frame.into_data() {
                        let came = u64::try_from(data.len()).unwrap_or(u64::MAX);
                        this.owed = this.owed.saturating_sub(came);
                        this.chunk = data;
                    }
                }
                Some(Err(error)) => {
                    this.over = true;
                    return Poll::Ready(Err(io::Error::other(error)));
                }
                None => {
                    this.over = true;
                    // A stream of HTTP/2 that is reset without an error
                    // ends like one that is complete.
                    if this.owed > 0 {
                        return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
                    }
                }
            }
        }
        Poll::Ready(Ok(&this.chunk))
    }

    fn consume(self: Pin<&mut Self>, read: usize) {
        self.get_mut().chunk.advance(read);
    }
}

impl AsyncRead for Source {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let data = ready!(self.as_mut().poll_fill_buf(cx))?;
        let read = data.len().min(buffer.remaining());
        buffer.put_slice(&data[..read]);
        self.consume(read);
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use flate2::Compression;
    use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
    use http::HeaderMap;
    use http::header::{CONTENT_ENCODING, HeaderValue};
    use tokio::io::BufReader;

    use super::{Coding, named_in, unpacked};

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn zlib(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn deflate(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn the_codings_of_a_body_are_read_as_a_browser_reads_them() {
        use Coding::{Brotli, Deflate, Gzip, Zstd};
        let named = |lines: &[&'static str]| {
            let mut headers = HeaderMap::new();
            for line in lines {
                headers.append(CONTENT_ENCODING, HeaderValue::from_static(line));
            }
            named_in(&headers)
        };
        assert_eq!(named(&["gzip"]), Some(vec![Gzip]));
        assert_eq!(named(&["GZIP"]), Some(vec![Gzip]));
        assert_eq!(named(&["X-Gzip"]), Some(vec![Gzip]));
        assert_eq!(
            named(&["deflate , br", "zstd"]),
            Some(vec![Deflate, Brotli, Zstd])
        );
        assert_eq!(named(&["identity, gzip,"]), Some(vec![Gzip]));
        // Nothing to undo, or something Kage cannot.
        for lines in [
            &[][..],
            &[""],
            &["identity"],
            &["aws-chunked"],
            &["gzip, compress"],
            &["gzip, gzip, gzip, gzip, gzip, gzip"],
        ] {
            assert_eq!(named(lines), None, "{lines:?}");
        }
    }

    /// The result does not depend on how the bytes arrive.
    #[tokio::test]
    async fn a_coded_body_is_undone_from_the_last_coding_to_the_first() {
        const TEXT: &[u8] = b"what the site meant";
        let mut two_members = gzip(TEXT);
        two_members.extend(gzip(b" and more"));
        for (codings, coded) in [
            (vec![], TEXT.to_vec()),
            (vec![Coding::Gzip], gzip(TEXT)),
            (vec![Coding::Gzip], two_members),
            (vec![Coding::Deflate], zlib(TEXT)),
            (vec![Coding::Deflate], deflate(TEXT)),
            (vec![Coding::Deflate, Coding::Gzip], gzip(&zlib(TEXT))),
            (vec![Coding::Gzip, Coding::Deflate], deflate(&gzip(TEXT))),
        ] {
            for at_once in [1, 7, 4096] {
                let mut source = BufReader::with_capacity(at_once, Cursor::new(coded.clone()));
                let (body, truncated) = unpacked(&mut source, &codings, 100).await.unwrap();
                assert_eq!(body, TEXT, "{codings:?} by {at_once}");
                assert!(!truncated);
                let mut source = BufReader::with_capacity(at_once, Cursor::new(coded.clone()));
                let (body, truncated) = unpacked(&mut source, &codings, 4).await.unwrap();
                assert_eq!(body, TEXT[..4], "{codings:?} by {at_once}");
                assert!(truncated);
            }
        }
        // No body is an empty one; a coded one that broke off is an error.
        let (body, _) = unpacked(&mut Cursor::new(Vec::<u8>::new()), &[Coding::Gzip], 100)
            .await
            .unwrap();
        assert!(body.is_empty());
        let mut cut = gzip(TEXT);
        cut.truncate(cut.len() - 9);
        unpacked(&mut Cursor::new(cut), &[Coding::Gzip], 100)
            .await
            .unwrap_err();
    }

    /// The body's limit holds for what lies between two codings as well.
    #[tokio::test]
    async fn what_lies_between_two_codings_is_limited_too() {
        // Blocks that hold nothing, and the last one.
        let mut blocks = [0_u8, 0, 0, 0xff, 0xff].repeat(100_000);
        blocks.extend([1, 0, 0, 0xff, 0xff]);
        let codings = [Coding::Deflate, Coding::Gzip];
        let coded = gzip(&blocks);
        let read = unpacked(&mut Cursor::new(coded.clone()), &codings, 1_000_000).await;
        assert!(read.unwrap().0.is_empty());
        unpacked(&mut Cursor::new(coded), &codings, 1000)
            .await
            .unwrap_err();
    }
}
