use qpw_audio::{
    pcm::PcmFormat::*,
    wav::{compact_header, inspect_compact_header, Reader, Writer},
    AudioFormat,
};
use std::io::ErrorKind;

// Mono U8 at 8 kHz, three samples and a padding byte.
const MONO: &[u8] = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\
                      \x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\x03\0\0\0\0\x80\xc0\0";

#[test]
fn compact_headers_keep_the_audio_at_offset_44() {
    let mono = AudioFormat::new(8000, 1).unwrap();
    assert_eq!(compact_header(mono, U8, 3).unwrap(), MONO[..44]);
    let stereo = AudioFormat::new(48_000, 2).unwrap();
    let mut bytes = compact_header(stereo, F32Le, 0).unwrap().to_vec();
    bytes.extend_from_slice(&0.25f32.to_le_bytes());
    bytes.extend_from_slice(&(-1.5f32).to_le_bytes());
    let header = compact_header(stereo, F32Le, 1).unwrap();
    assert_eq!(inspect_compact_header(header).unwrap(), (stereo, F32Le, 8));
    assert_eq!(&header[36..40], b"data");
    bytes[..44].copy_from_slice(&header);
    let mut reader = Reader::new(bytes.as_slice()).unwrap();
    let mut frame = [0.0; 2];
    assert_eq!(reader.read_frames(&mut frame).unwrap(), 1);
    assert_eq!(frame, [0.25, -1.5]);
    let max = (u32::MAX - 36) / 8;
    assert!(compact_header(stereo, F32Le, max).is_ok());
    assert!(compact_header(stereo, F32Le, max + 1).is_err());
}

#[test]
fn recovery_ignores_only_the_length_fields() {
    let format = AudioFormat::new(44_100, 2).unwrap();
    let mut header = compact_header(format, F32Le, 0).unwrap();
    header[4..8].fill(0xff);
    header[40..].copy_from_slice(&17u32.to_le_bytes());
    assert!(Reader::new(header.as_slice()).is_err());
    assert_eq!(inspect_compact_header(header).unwrap(), (format, F32Le, 17));
    for offset in [0, 8, 12, 16, 20, 22, 24, 28, 32, 34, 36] {
        let mut broken = header;
        broken[offset] ^= 0xff;
        assert!(inspect_compact_header(broken).is_err(), "offset {offset}");
    }
}

#[test]
fn writes_known_header_and_pads_once() {
    let format = AudioFormat::new(8000, 1).unwrap();
    let mut writer = Writer::new(Vec::new(), format, U8, 3).unwrap();
    writer.write_frames(&[-1.0, 0.0]).unwrap();
    writer.write_frames(&[0.5]).unwrap();
    assert_eq!(writer.finish().unwrap(), MONO);
}

#[test]
fn skips_padded_metadata_and_stops_at_end_of_data() {
    let mut file = MONO.to_vec();
    file.splice(36..36, *b"JUNK\x03\0\0\0abc\0");
    file[4] += 12;
    file.extend_from_slice(b"next");
    let mut source = file.as_slice();
    let mut reader = Reader::new(&mut source).unwrap();
    let mut samples = [9.0; 4];
    assert_eq!(reader.read_frames(&mut samples).unwrap(), 3);
    assert_eq!(samples, [-1.0, 0.0, 0.5, 9.0]);
    assert_eq!(reader.read_frames(&mut samples).unwrap(), 0);
    assert_eq!(source, b"next");
}

#[test]
fn all_encodings_span_multiple_conversion_blocks() {
    let format = AudioFormat::new(48_000, 2).unwrap();
    let input = [-1.0, 0.25, -0.5, 0.0].repeat(2048);
    for encoding in [U8, I16Le, I24Le, I32Le, F32Le] {
        let mut writer = Writer::new(Vec::new(), format, encoding, 4096).unwrap();
        writer.write_frames(&input).unwrap();
        let file = writer.finish().unwrap();
        assert_eq!(file[4..8], ((file.len() - 8) as u32).to_le_bytes());
        if encoding == F32Le {
            assert_eq!(&file[38..50], b"fact\x04\0\0\0\0\x10\0\0");
        }
        let mut reader = Reader::new(file.as_slice()).unwrap();
        assert_eq!(reader.format(), format);
        assert_eq!(reader.encoding(), encoding);
        assert_eq!(reader.remaining_frames(), 4096);
        let mut output = vec![9.0; input.len()];
        assert_eq!(reader.read_frames(&mut output[..3]).unwrap(), 1);
        assert_eq!(output[2], 9.0);
        assert_eq!(reader.remaining_frames(), 4095);
        assert_eq!(reader.read_frames(&mut output[2..]).unwrap(), 4095);
        assert_eq!(reader.remaining_frames(), 0);
        assert_eq!(input, output);
    }
}

#[test]
fn truncated_header_data_or_padding_fails() {
    for end in 0..MONO.len() {
        let result = Reader::new(&MONO[..end]).and_then(|mut r| r.read_frames(&mut [0.0; 3]));
        assert_eq!(result.unwrap_err().kind(), ErrorKind::UnexpectedEof);
    }
}

#[test]
fn rejects_invalid_sizes_formats_and_partial_frames() {
    for (offset, value) in [
        (0, 0),
        (4, 38),
        (8, 0),
        (12, 0),
        (16, 17),
        (20, 6),
        (22, 0),
        (28, 0),
        (32, 0),
        (34, 12),
        (36, 0),
        (40, 5),
    ] {
        let mut file = MONO.to_vec();
        file[offset] = value;
        assert!(Reader::new(file.as_slice()).is_err(), "offset {offset}");
    }
    let mut file = MONO.to_vec();
    file[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(Reader::new(file.as_slice()).is_err());
    file[40..44].copy_from_slice(&3u32.to_le_bytes());
    file[22] = 2;
    file[28..32].copy_from_slice(&16_000u32.to_le_bytes());
    file[32] = 2;
    assert!(Reader::new(file.as_slice()).is_err());
}

#[test]
fn writer_checks_size_and_frame_count_before_writing() {
    let format = AudioFormat::new(48_000, 2).unwrap();
    let mut file = Vec::new();
    assert!(Writer::new(&mut file, format, I32Le, u32::MAX).is_err());
    assert!(file.is_empty());
    let mut writer = Writer::new(&mut file, format, I16Le, 1).unwrap();
    assert!(writer.write_frames(&[0.0]).is_err());
    assert!(writer.write_frames(&[0.0; 4]).is_err());
    writer.write_frames(&[0.0; 2]).unwrap();
    assert_eq!(writer.finish().unwrap().len(), 48);
    let short = Writer::new(Vec::new(), format, I16Le, 1).unwrap();
    assert!(short.finish().is_err());
    let empty = Writer::new(Vec::new(), format, I16Le, 0)
        .unwrap()
        .finish()
        .unwrap();
    assert_eq!(Reader::new(empty.as_slice()).unwrap().remaining_frames(), 0);
}

#[test]
fn failed_partial_write_invalidates_stream() {
    let format = AudioFormat::new(48_000, 1).unwrap();
    let mut file = [0; 45];
    let mut writer = Writer::new(file.as_mut_slice(), format, I16Le, 1).unwrap();
    assert_eq!(
        writer.write_frames(&[1.0]).unwrap_err().kind(),
        ErrorKind::WriteZero
    );
    assert!(writer.write_frames(&[]).is_err());
    assert!(writer.finish().is_err());
}
