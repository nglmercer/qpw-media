use qpw_video::{
    y4m::{Reader, Writer},
    Frame, FrameRate, PixelFormat, VideoSpec,
};
use std::io::{BufReader, ErrorKind};

const HEADER: &[u8] = b"YUV4MPEG2 W2 H2 F30000:1001 Ip A1:1 C420jpeg XCOLORRANGE=LIMITED\n";

fn spec(format: PixelFormat) -> VideoSpec {
    VideoSpec::new(2, 2, format, FrameRate::new(30_000, 1_001).unwrap()).unwrap()
}

#[test]
fn writes_padded_and_tight_frames_and_reads_from_a_tiny_buffer() {
    let stream = spec(PixelFormat::I420);
    let padded = [16, 32, 0, 64, 235, 0, 128, 0, 0, 140];
    let tight = [16, 32, 64, 235, 128, 140];
    let mut writer = Writer::new(Vec::new(), stream).unwrap();
    writer
        .write_frame(Frame::with_strides(stream, &padded, [3, 3, 1]).unwrap())
        .unwrap();
    writer
        .write_frame(Frame::new(stream, &tight).unwrap())
        .unwrap();
    writer.flush().unwrap();
    let bytes = writer.into_inner();
    assert_eq!(
        bytes,
        [HEADER, b"FRAME\n", &tight, b"FRAME\n", &tight].concat()
    );

    let mut reader = Reader::new(BufReader::with_capacity(2, bytes.as_slice())).unwrap();
    assert_eq!(stream, reader.spec());
    let mut output = [0; 6];
    for _ in 0..2 {
        output.fill(0);
        assert!(reader.read_frame(&mut output).unwrap());
        assert_eq!(output, tight);
    }
    assert!(!reader.read_frame(&mut output).unwrap());
    assert_eq!(output, tight);
}

#[test]
fn caller_mistakes_do_not_advance_the_stream() {
    let other = spec(PixelFormat::Nv12);
    let mut bytes = Vec::new();
    assert!(Writer::new(&mut bytes, other).is_err());
    assert!(bytes.is_empty());
    let mut writer = Writer::new(&mut bytes, spec(PixelFormat::I420)).unwrap();
    let wrong = Frame::new(other, &[0; 6]).unwrap();
    assert_eq!(
        writer.write_frame(wrong).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(bytes, HEADER);

    let data = [HEADER, b"FRAME Xvendor=1\n123456"].concat();
    let mut reader = Reader::new(data.as_slice()).unwrap();
    assert_eq!(
        reader.read_frame(&mut [0; 5]).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    let mut output = [0; 6];
    assert!(reader.read_frame(&mut output).unwrap());
    assert_eq!(output, *b"123456");
    assert!(reader.into_inner().is_empty());
}

#[test]
fn rejects_unsupported_and_ambiguous_streams() {
    for header in [
        "YUV4MPEG W2 H2 F30:1 Ip",
        "YUV4MPEG2 W2 H2 F0:0 Ip",
        "YUV4MPEG2 W2 H2 F30 Ip",
        "YUV4MPEG2 W2 H2 F30:1 It",
        "YUV4MPEG2 W2 H2 F30:1",
        "YUV4MPEG2 W2 H2 Ip",
        "YUV4MPEG2 W2 H3 F30:1 Ip",
        "YUV4MPEG2 W4294967296 H2 F30:1 Ip",
        "YUV4MPEG2 W2 H2 F30:1 Ip W4",
        "YUV4MPEG2 W2 H2 F30:1 Ip C420p10",
        "YUV4MPEG2 W2 H2 F30:1 Ip C422",
        "YUV4MPEG2 W2 H2 F30:1 Ip C420mpeg2",
        "YUV4MPEG2 W2 H2 F30:1 Ip XCOLORRANGE=FULL",
        "YUV4MPEG2 W2 H2 F30:1 Ip XYSCSS=420P10",
    ] {
        let line = format!("{header}\n");
        assert!(
            matches!(Reader::new(line.as_bytes()), Err(e) if e.kind() == ErrorKind::InvalidData),
            "{header}"
        );
    }
    let header = b"YUV4MPEG2 Ip F60:2 W2 H2 C420 A0:0 XYSCSS=420JPEG\n";
    let reader = Reader::new(header.as_slice()).unwrap();
    assert_eq!(reader.spec().fps(), FrameRate::new(30, 1).unwrap());
}

#[test]
fn distinguishes_clean_eof_truncation_and_invalid_headers() {
    for cut in 0..HEADER.len() {
        assert!(
            matches!(Reader::new(&HEADER[..cut]), Err(e) if e.kind() == ErrorKind::UnexpectedEof)
        );
    }
    let frame = b"FRAME\n123456";
    for cut in 1..frame.len() {
        let bytes = [HEADER, &frame[..cut]].concat();
        let mut reader = Reader::new(bytes.as_slice()).unwrap();
        assert_eq!(
            reader.read_frame(&mut [0; 6]).unwrap_err().kind(),
            ErrorKind::UnexpectedEof
        );
    }
    for marker in ["FRAMED\n", "FRAME Itpp\n", "FRAME XCOLORRANGE=FULL\n", "\n"] {
        let bytes = [HEADER, marker.as_bytes()].concat();
        let mut reader = Reader::new(bytes.as_slice()).unwrap();
        assert_eq!(
            reader.read_frame(&mut [0; 6]).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}

#[test]
fn stops_parsing_long_headers_at_the_limit() {
    let long = [b'X'; 4096];
    let mut input = long.as_slice();
    assert!(matches!(Reader::new(&mut input), Err(e) if e.kind() == ErrorKind::InvalidData));
    assert_eq!(input.len(), long.len() - 1024);
    let bytes = [HEADER, &long].concat();
    let mut reader = Reader::new(bytes.as_slice()).unwrap();
    assert_eq!(
        reader.read_frame(&mut [0; 6]).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(reader.into_inner().len(), long.len() - 1024);
}
