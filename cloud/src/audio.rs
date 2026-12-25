//! Pure-Rust audio decoding for the Live Inquiry demo.
//!
//! The `live-transcription` CLI lets lawyers point `--audio` at whatever
//! recording they have — an iPhone Voice Memo (`.m4a`/AAC), an `.mp3`, a
//! `.wav`, a `.flac`, an `.ogg`. Google Speech-to-Text v2's auto-decoding
//! does not accept every container (notably AAC/ALAC `.m4a`), so rather than
//! make the caller pre-convert, we decode the file ourselves with
//! [Symphonia] into 16-bit mono PCM and hand Google raw `LINEAR16` samples.
//!
//! Symphonia probes the format from the file contents (the extension is only
//! a hint), so callers never have to name the codec.
//!
//! [Symphonia]: https://docs.rs/symphonia

use std::fs::File;
use std::path::Path;

use symphonia::core::audio::GenericAudioBufferRef;
use symphonia::core::codecs::audio::{AudioDecoderOptions, CODEC_ID_NULL_AUDIO};
use symphonia::core::codecs::CodecParameters;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use thiserror::Error;

/// A decoded recording: interleaved-free 16-bit mono PCM and its sample rate.
#[derive(Debug, Clone)]
pub struct DecodedAudio {
    /// Signed 16-bit samples, one channel (mono).
    pub samples: Vec<i16>,
    /// Sample rate in hertz, as reported by the decoder.
    pub sample_rate: u32,
}

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("io error on {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("could not decode audio (unsupported or corrupt format): {0}")]
    Decode(#[from] SymphoniaError),
    #[error("audio file has no decodable audio track")]
    NoTrack,
    #[error("decoder did not report a sample rate")]
    NoSampleRate,
    #[error("audio file decoded to zero samples")]
    Empty,
}

/// Decode any Symphonia-supported audio file into 16-bit mono PCM.
///
/// Multi-channel audio is down-mixed to mono by averaging the channels of
/// each frame, which is what speech recognition wants. The sample rate is
/// preserved (Google STT accepts the native rate via `explicitDecodingConfig`).
///
/// # Errors
///
/// Returns [`AudioError`] if the file cannot be opened, the format is not
/// recognized, no audio track is present, or it decodes to nothing.
pub fn decode_to_mono_pcm16(path: &Path) -> Result<DecodedAudio, AudioError> {
    let file = File::open(path).map_err(|source| AudioError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let stream = MediaSourceStream::new(Box::new(file), MediaSourceStreamOptions::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let mut format = symphonia::default::get_probe().probe(
        &hint,
        stream,
        FormatOptions::default(),
        MetadataOptions::default(),
    )?;

    let (track_id, codec_params, mut sample_rate) = format
        .tracks()
        .iter()
        .find_map(|track| match &track.codec_params {
            Some(CodecParameters::Audio(params)) if params.codec != CODEC_ID_NULL_AUDIO => {
                Some((track.id, params.clone(), params.sample_rate.unwrap_or(0)))
            }
            _ => None,
        })
        .ok_or(AudioError::NoTrack)?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&codec_params, &AudioDecoderOptions::default())?;

    let mut samples: Vec<i16> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            // Clean end of stream: Symphonia signals EOF as an io error.
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                break;
            }
            Err(e) => return Err(e.into()),
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(audio_buf) => {
                if sample_rate == 0 {
                    sample_rate = audio_buf.spec().rate();
                }
                append_mono_i16(&audio_buf, &mut samples);
            }
            // A recoverable decode hiccup: skip the packet, keep going.
            Err(SymphoniaError::DecodeError(_)) => {}
            Err(e) => return Err(e.into()),
        }
    }

    if sample_rate == 0 {
        return Err(AudioError::NoSampleRate);
    }
    if samples.is_empty() {
        return Err(AudioError::Empty);
    }
    Ok(DecodedAudio {
        samples,
        sample_rate,
    })
}

/// Convert one decoded buffer to mono `i16` and append it to `out`.
fn append_mono_i16(decoded: &GenericAudioBufferRef<'_>, out: &mut Vec<i16>) {
    let channels = decoded.spec().channels().count().max(1);

    let mut interleaved = Vec::with_capacity(decoded.samples_interleaved());
    decoded.copy_to_vec_interleaved::<i16>(&mut interleaved);

    if channels == 1 {
        out.extend_from_slice(&interleaved);
        return;
    }
    let divisor = i32::try_from(channels).unwrap_or(1).max(1);
    for frame in interleaved.chunks(channels) {
        let sum: i32 = frame.iter().map(|&s| i32::from(s)).sum();
        let avg = sum / divisor;
        out.push(i16::try_from(avg).unwrap_or(if avg < 0 { i16::MIN } else { i16::MAX }));
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_to_mono_pcm16, AudioError};
    use std::io::Write;

    /// A minimal 16-bit mono WAV (440 Hz-ish square wave) written by hand,
    /// decoded back through Symphonia. Proves the round-trip without a
    /// committed binary fixture or any external tool.
    #[test]
    fn decodes_a_handwritten_wav() {
        let sample_rate: u32 = 8000;
        let frames: u32 = 1600; // 0.2s
        let data_len = frames * 2; // 16-bit mono

        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
        wav.extend_from_slice(&2u16.to_le_bytes()); // block align
        wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        for i in 0..frames {
            let s: i16 = if i % 2 == 0 { 8000 } else { -8000 };
            wav.extend_from_slice(&s.to_le_bytes());
        }

        let mut tmp = tempfile::Builder::new()
            .suffix(".wav")
            .tempfile()
            .expect("tempfile");
        tmp.write_all(&wav).expect("write wav");
        tmp.flush().expect("flush");

        let decoded = decode_to_mono_pcm16(tmp.path()).expect("decode wav");
        assert_eq!(decoded.sample_rate, sample_rate);
        assert_eq!(decoded.samples.len(), frames as usize);
    }

    /// A 16-bit PCM WAV with `channels` interleaved channels, each frame given by `frame(i)`.
    fn pcm_wav(
        channels: u16,
        frames: u32,
        frame: impl Fn(u32) -> Vec<i16>,
    ) -> tempfile::NamedTempFile {
        let sample_rate: u32 = 8000;
        let block = u32::from(channels) * 2;
        let data_len = frames * block;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * block).to_le_bytes());
        wav.extend_from_slice(&u16::try_from(block).unwrap().to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        for i in 0..frames {
            for sample in frame(i) {
                wav.extend_from_slice(&sample.to_le_bytes());
            }
        }
        let mut tmp = tempfile::Builder::new()
            .suffix(".wav")
            .tempfile()
            .expect("tempfile");
        tmp.write_all(&wav).expect("write wav");
        tmp.flush().expect("flush");
        tmp
    }

    #[test]
    fn stereo_frames_are_averaged_to_one_mono_sample_each() {
        let wav = pcm_wav(2, 800, |i| {
            if i % 2 == 0 {
                vec![1000, 3000]
            } else {
                vec![-4000, -2000]
            }
        });
        let decoded = decode_to_mono_pcm16(wav.path()).expect("decode stereo wav");
        assert_eq!(decoded.samples.len(), 800);
        assert_eq!(&decoded.samples[..2], &[2000, -3000]);
    }

    #[test]
    fn a_missing_file_and_a_silent_track_are_refused() {
        let missing = std::path::Path::new("/nonexistent/navigator-audio-fixture.wav");
        assert!(matches!(
            decode_to_mono_pcm16(missing),
            Err(AudioError::Io { .. })
        ));
        let quiet = |frames| pcm_wav(1, frames, |_| vec![0]);
        let decoded = decode_to_mono_pcm16(quiet(4).path()).unwrap();
        assert_eq!(decoded.samples, [0; 4]);
        assert!(decode_to_mono_pcm16(quiet(0).path()).is_err());
    }

    #[test]
    fn rejects_a_non_audio_file() {
        let mut tmp = tempfile::Builder::new()
            .suffix(".m4a")
            .tempfile()
            .expect("tempfile");
        tmp.write_all(b"this is not audio").expect("write");
        tmp.flush().expect("flush");

        let err = decode_to_mono_pcm16(tmp.path()).expect_err("garbage must not decode");
        assert!(
            matches!(err, AudioError::Decode(_) | AudioError::NoTrack),
            "expected a decode/no-track error, got {err:?}"
        );
    }

    /// One Matroska element: its id, an eight-byte size, and its payload.
    fn element(id: &[u8], payload: &[u8]) -> Vec<u8> {
        let size = (1_u64 << 56) | payload.len() as u64;
        [id, &size.to_be_bytes(), payload].concat()
    }

    /// A Matroska recording with captions on track 1 and `codec` audio on track 2, holding `packets` as
    /// `(track, bytes)`.
    fn captioned(codec: &str, packets: &[(u8, &[u8])]) -> tempfile::NamedTempFile {
        let track = |number: u8, kind: u8, codec: &str, audio: &[u8]| {
            let fields = [
                element(&[0xD7], &[number]),
                element(&[0x73, 0xC5], &[number]),
                element(&[0x83], &[kind]),
                element(&[0x86], codec.as_bytes()),
                audio.to_vec(),
            ];
            element(&[0xAE], &fields.concat())
        };
        let sound = [
            element(&[0xB5], &8000_f64.to_be_bytes()),
            element(&[0x9F], &[1]),
            element(&[0x62, 0x64], &[16]),
        ];
        let sound = element(&[0xE1], &sound.concat());
        let tracks = [track(1, 17, "S_TEXT/UTF8", &[]), track(2, 2, codec, &sound)];
        let blocks = packets.iter().map(|(track, bytes)| {
            let head = [0x80 | track, 0, 0, 0x80];
            element(&[0xA3], &[&head, *bytes].concat())
        });
        let cluster = [element(&[0xE7], &[0]), blocks.collect::<Vec<_>>().concat()];
        let info = [
            element(&[0x2A, 0xD7, 0xB1], &[0x0F, 0x42, 0x40]),
            element(&[0x4D, 0x80], b"synthetic"),
            element(&[0x57, 0x41], b"synthetic"),
        ];
        let segment = [
            element(&[0x15, 0x49, 0xA9, 0x66], &info.concat()),
            element(&[0x16, 0x54, 0xAE, 0x6B], &tracks.concat()),
            element(&[0x1F, 0x43, 0xB6, 0x75], &cluster.concat()),
        ];
        let file = [
            element(
                &[0x1A, 0x45, 0xDF, 0xA3],
                &element(&[0x42, 0x82], b"matroska"),
            ),
            element(&[0x18, 0x53, 0x80, 0x67], &segment.concat()),
        ];
        let mut tmp = tempfile::Builder::new().suffix(".mkv").tempfile().unwrap();
        tmp.write_all(&file.concat()).unwrap();
        tmp.flush().unwrap();
        tmp
    }

    #[test]
    fn captions_beside_the_recording_are_not_decoded_as_sound() {
        let file = captioned(
            "A_PCM/INT/LIT",
            &[
                (1, b"Synthetic caption"),
                (2, &[232, 3, 24, 252]),
                (1, b"x"),
            ],
        );
        let decoded = decode_to_mono_pcm16(file.path()).unwrap();
        assert_eq!(decoded.samples, [1000, -1000]);
        assert_eq!(decoded.sample_rate, 8000);
    }

    /// One packet the decoder cannot read is skipped; a recording it cannot read at all, or one the container
    /// places on no track, is an error.
    #[test]
    fn an_unreadable_packet_is_skipped_and_an_unreadable_recording_is_refused() {
        const MP3: &str = "A_MPEG/L3";
        let decode = |codec, packet: (u8, &[u8])| {
            decode_to_mono_pcm16(captioned(codec, &[packet]).path()).unwrap_err()
        };
        let short_frame = decode(MP3, (2, &[0xFF, 0xFB, 0x90, 0x00]));
        assert!(matches!(short_frame, AudioError::Empty));
        let no_frame = decode(MP3, (2, &[0; 64]));
        assert!(matches!(no_frame, AudioError::Decode(_)));
        let stray = decode("A_PCM/INT/LIT", (9, &[1, 0]));
        assert!(matches!(stray, AudioError::Decode(_)));
    }

    #[test]
    fn a_recording_that_states_no_sample_rate_is_refused() {
        let wav = pcm_wav(1, 100, |_| vec![1]);
        let mut bytes = std::fs::read(wav.path()).unwrap();
        bytes[24..28].fill(0);
        std::fs::write(wav.path(), &bytes).unwrap();
        let refused = decode_to_mono_pcm16(wav.path()).unwrap_err();
        assert!(matches!(refused, AudioError::NoSampleRate));
    }

    /// A recording cut off mid-file keeps the audio that arrived.
    #[test]
    fn a_truncated_recording_decodes_the_audio_that_arrived() {
        let wav = pcm_wav(1, 1600, |_| vec![1200]);
        let bytes = std::fs::read(wav.path()).unwrap();
        let mut cut = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
        cut.write_all(&bytes[..bytes.len() - 1001]).unwrap();
        cut.flush().unwrap();
        let decoded = decode_to_mono_pcm16(cut.path()).unwrap();
        assert!(!decoded.samples.is_empty());
        assert!(decoded.samples.len() < 1600);
        assert!(decoded.samples.iter().all(|sample| *sample == 1200));
    }
}
