//! Reads H.264 video from MP4 files, frame by frame.

use std::{
    collections::VecDeque,
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom},
    path::Path,
    time::Duration,
};

use image::{DynamicImage, ImageError, ImageResult, Rgb, RgbImage};
use re_mp4::{Mp4, Sample, TrackKind};
use rust_h264::{
    decoder::{ChromaFormat, Frame, OrderedDecoder},
    nal::{parse_avcc, parse_avcc_config, parse_sps_info},
};

fn invalid(message: impl Into<String>) -> ImageError {
    io::Error::new(io::ErrorKind::InvalidData, message.into()).into()
}

pub struct Video {
    file: BufReader<File>,
    file_size: u64,
    samples: std::vec::IntoIter<Sample>,
    /// Size of the length before each unit of a sample.
    length_size: usize,
    decoder: OrderedDecoder<Duration>,
    /// Decoded frames in display order.
    ready: VecDeque<(Frame, Duration)>,
    finished: bool,
    last_duration: Duration,
    colors: Colors,
    /// Quarter turns clockwise. Phones store upright video sideways.
    turns: u8,
}

impl Video {
    /// Whether the file is an MP4 or a similar format.
    pub fn matches(path: &Path) -> io::Result<bool> {
        let mut start = [0; 8];
        match File::open(path)?.read_exact(&mut start) {
            Ok(()) => Ok(&start[4..] == b"ftyp"),
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
            Err(err) => Err(err),
        }
    }

    pub fn open(path: &Path) -> ImageResult<Self> {
        let file = File::open(path)?;
        let file_size = file.metadata()?.len();
        let mut file = BufReader::new(file);
        let mp4 = Mp4::read(&mut file, file_size).map_err(|err| invalid(err.to_string()))?;
        let track = mp4
            .tracks()
            .values()
            .find(|track| track.kind == Some(TrackKind::Video))
            .ok_or_else(|| invalid("it has no video"))?;
        let codec = track.codec_string(&mp4).unwrap_or_default();
        if !codec.starts_with("avc") {
            return Err(invalid(format!(
                "only H.264 video is supported, not {codec:?}"
            )));
        }
        let config = track
            .raw_codec_config(&mp4)
            .ok_or_else(|| invalid("the video has no settings"))?;
        let config = parse_avcc_config(&config).map_err(invalid)?;
        let mut decoder = OrderedDecoder::new();
        for unit in config.sps_nals.iter().chain(&config.pps_nals) {
            decoder
                .decode_nal_with_meta(unit, Duration::ZERO)
                .map_err(|err| invalid(err.to_string()))?;
        }
        let info = config.sps_nals.first().and_then(|n| parse_sps_info(n).ok());
        let info = info.ok_or_else(|| invalid("the video has no settings"))?;

        let matrix = &track.trak(&mp4).tkhd.matrix;
        let turns = match (matrix.a.signum(), matrix.b.signum()) {
            (0, 1) => 1,
            (-1, 0) => 2,
            (0, -1) => 3,
            _ => 0,
        };
        let last_duration = track.samples.last().map_or(Duration::ZERO, |sample| {
            time(sample.duration as i64, sample.timescale)
        });
        Ok(Self {
            file,
            file_size,
            length_size: config.length_size,
            decoder,
            ready: VecDeque::new(),
            finished: false,
            last_duration,
            colors: Colors::new(info.matrix, info.full_range, info.height),
            turns,
            samples: track.samples.clone().into_iter(),
        })
    }

    /// The next frame and when it starts.
    pub fn next_frame(&mut self) -> ImageResult<Option<(Frame, Duration)>> {
        while self.ready.is_empty() && !self.finished {
            let Some(sample) = self.samples.next() else {
                self.finished = true;
                self.ready.extend(self.decoder.flush_with_meta());
                break;
            };
            if sample.size > self.file_size {
                return Err(invalid("the video is incomplete"));
            }
            let mut data = vec![0; sample.size as usize];
            self.file.seek(SeekFrom::Start(sample.offset))?;
            self.file.read_exact(&mut data)?;
            let start = time(sample.composition_timestamp, sample.timescale);
            for unit in parse_avcc(&data, self.length_size) {
                let frames = self
                    .decoder
                    .decode_nal_with_meta(&unit, start)
                    .map_err(|err| invalid(err.to_string()))?;
                self.ready.extend(frames);
            }
        }
        Ok(self.ready.pop_front())
    }

    /// How long the last frame is shown.
    pub fn last_duration(&self) -> Duration {
        self.last_duration
    }

    /// Converts a frame of this video to an upright image.
    pub fn image(&self, frame: &Frame) -> DynamicImage {
        let image = DynamicImage::ImageRgb8(self.colors.convert(frame));
        match self.turns {
            1 => image.rotate90(),
            2 => image.rotate180(),
            3 => image.rotate270(),
            _ => image,
        }
    }
}

fn time(units: i64, timescale: u64) -> Duration {
    let nanos = units.max(0) as u128 * 1_000_000_000 / u128::from(timescale.max(1));
    Duration::from_nanos(nanos as u64)
}

/// How to convert YUV to RGB, in 1/65536ths.
struct Colors {
    black: i32,
    y: i32,
    red_v: i32,
    green_u: i32,
    green_v: i32,
    blue_u: i32,
}

impl Colors {
    /// `matrix` is a code from the H.264 standard.
    fn new(matrix: u8, full_range: bool, height: u32) -> Self {
        let (red, blue) = match matrix {
            1 => (0.2126, 0.0722),
            4..=6 => (0.299, 0.114),
            9 | 10 => (0.2627, 0.0593),
            // Not specified. Players then assume BT.709 for HD and BT.601 below that.
            _ if height >= 720 => (0.2126, 0.0722),
            _ => (0.299, 0.114),
        };
        let green = 1.0 - red - blue;
        let (black, y, chroma) = if full_range {
            (0, 1.0, 1.0)
        } else {
            (16, 255.0 / 219.0, 255.0 / 224.0)
        };
        let fixed = |value: f64| (value * 65536.0).round() as i32;
        Self {
            black,
            y: fixed(y),
            red_v: fixed(2.0 * (1.0 - red) * chroma),
            green_u: fixed(-2.0 * (1.0 - blue) * blue / green * chroma),
            green_v: fixed(-2.0 * (1.0 - red) * red / green * chroma),
            blue_u: fixed(2.0 * (1.0 - blue) * chroma),
        }
    }

    fn convert(&self, frame: &Frame) -> RgbImage {
        let extra_bits = frame.bit_depth - 8;
        let sample = |plane: &[u8], index| i32::from(frame.sample(plane, index) >> extra_bits);
        let (width, chroma_width) = (frame.width as usize, frame.chroma_width() as usize);
        let halve_rows = usize::from(frame.chroma_format == ChromaFormat::Yuv420);
        RgbImage::from_fn(frame.width, frame.height, |x, y| {
            let (x, y) = (x as usize, y as usize);
            let chroma = (y >> halve_rows) * chroma_width + x / 2;
            let luma = (sample(&frame.y, y * width + x) - self.black) * self.y + 32768;
            let u = sample(&frame.u, chroma) - 128;
            let v = sample(&frame.v, chroma) - 128;
            Rgb([
                luma + self.red_v * v,
                luma + self.green_u * u + self.green_v * v,
                luma + self.blue_u * u,
            ]
            .map(|value| (value >> 16).clamp(0, 255) as u8))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_common_color_standards() {
        for (matrix, full_range, yuv, rgb) in [
            (1, false, [16, 128, 128], [0, 0, 0]),
            (1, false, [235, 128, 128], [255, 255, 255]),
            (1, false, [63, 102, 240], [255, 0, 0]),
            (6, false, [81, 90, 240], [255, 0, 0]),
            (6, true, [76, 85, 255], [255, 0, 0]),
            (1, true, [128, 128, 128], [128, 128, 128]),
        ] {
            let frame = Frame {
                width: 2,
                height: 2,
                y: vec![yuv[0]; 4],
                u: vec![yuv[1]],
                v: vec![yuv[2]],
                pic_order_cnt: 0,
                chroma_format: ChromaFormat::Yuv420,
                bit_depth: 8,
            };
            let image = Colors::new(matrix, full_range, 1080).convert(&frame);
            for (actual, expected) in image.get_pixel(1, 1).0.into_iter().zip(rgb) {
                assert!(
                    actual.abs_diff(expected) <= 2,
                    "{matrix} {full_range}: {:?} instead of {rgb:?}",
                    image.get_pixel(1, 1)
                );
            }
        }
    }
}
