//! Pure-Rust Espressif ROM bootloader (SLIP) client for ESP8266 and ESP32.
//!
//! Protocol logic (`SlipSession<S>`) is generic over `Read + Write` so framing,
//! silicon fingerprinting, abort-before-erase gating, and block retries are
//! unit-tested without touching real serial hardware.

use std::io::{ErrorKind, Read, Write};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serialport::{ClearBuffer, SerialPort};

use crate::device::manifest::BoardSpec;

use super::{ChipFamily, ChipFingerprint, FlashProgress, verify_fingerprint};

const SYNC_BAUDS: [u32; 2] = [115_200, 460_800];
const OPEN_BAUD: u32 = 115_200;
const PORT_TIMEOUT_MS: u64 = 100;
const FLASH_WRITE_SIZE: u32 = 0x400;
const FLASH_SECTOR_SIZE: u32 = 0x1000;
const CHIP_DETECT_MAGIC_REG: u32 = 0x4000_1000;
const ESP8266_OTP_MAC0: u32 = 0x3FF0_0050;
const ESP8266_OTP_MAC1: u32 = 0x3FF0_0054;
const ESP8266_OTP_MAC3: u32 = 0x3FF0_005C;
const ESP32_EFUSE_BLK0_RDATA1: u32 = 0x3FF5_A004;
const ESP32_EFUSE_BLK0_RDATA2: u32 = 0x3FF5_A008;

const CHECKSUM_MAGIC: u8 = 0xEF;
#[derive(Debug)]
struct Rejected {
    op: u8,
    status: u8,
    reason: u8,
}
impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ROM opcode {:#04x} failed: status {} reason {}",
            self.op, self.status, self.reason
        )
    }
}
impl std::error::Error for Rejected {}

const WRITE_BLOCK_ATTEMPTS: u32 = 3;
const RESPONSE_SKIP_LIMIT: usize = 20;
const NOISE_CAP: usize = 2048;

const FLASH_BEGIN: u8 = 0x02;
const FLASH_DATA: u8 = 0x03;
const SYNC: u8 = 0x08;
const READ_REG: u8 = 0x0A;
const SPI_ATTACH: u8 = 0x0D;
const CHANGE_BAUDRATE: u8 = 0x0F;

/// Encode a ROM packet with SLIP framing (`0xC0` delimiters, `0xDB` escapes).
pub fn slip_encode(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 2);
    out.push(0xC0);
    for &b in payload {
        match b {
            0xC0 => out.extend_from_slice(&[0xDB, 0xDC]),
            0xDB => out.extend_from_slice(&[0xDB, 0xDD]),
            _ => out.push(b),
        }
    }
    out.push(0xC0);
    out
}

#[derive(Debug, PartialEq, Eq)]
pub enum Slip {
    Frame(Vec<u8>, usize),
    Garbage(usize),
    Incomplete,
}

/// Decode one SLIP frame from the front of `buf`, discarding leading boot noise.
pub fn slip_decode(buf: &[u8]) -> Slip {
    let Some(start) = buf.iter().position(|&b| b == 0xC0) else {
        return if buf.len() > NOISE_CAP {
            Slip::Garbage(buf.len())
        } else {
            Slip::Incomplete
        };
    };
    let mut payload = Vec::with_capacity(buf.len() - start);
    let mut i = start + 1;
    while i < buf.len() {
        match buf[i] {
            0xC0 => {
                if payload.is_empty() {
                    // Consecutive 0xC0 delimiters (e.g. a trailing 0xC0 from a partial
                    // prior frame followed by the opening 0xC0 of the next reply):
                    // drop only up to the second 0xC0 so the real frame keeps its header.
                    return Slip::Garbage(i);
                }
                return Slip::Frame(payload, i + 1);
            }
            0xDB => match buf.get(i + 1) {
                Some(0xDC) => {
                    payload.push(0xC0);
                    i += 2;
                }
                Some(0xDD) => {
                    payload.push(0xDB);
                    i += 2;
                }
                _ => return Slip::Garbage(i + 2),
            },
            b => {
                payload.push(b);
                i += 1;
            }
        }
    }
    if payload.len() > NOISE_CAP {
        Slip::Garbage(buf.len())
    } else {
        Slip::Incomplete
    }
}

fn slip_drop(buf: &mut Vec<u8>) -> bool {
    match slip_decode(buf) {
        Slip::Frame(_, used) | Slip::Garbage(used) => {
            buf.drain(..used);
            true
        }
        Slip::Incomplete => false,
    }
}

fn xor_checksum(data: &[u8]) -> u8 {
    let mut state = CHECKSUM_MAGIC;
    for &b in data {
        state ^= b;
    }
    state
}

fn encode_request(op: u8, payload: &[u8], checksum: u32) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(8 + payload.len());
    pkt.push(0x00);
    pkt.push(op);
    pkt.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    pkt.extend_from_slice(&checksum.to_le_bytes());
    pkt.extend_from_slice(payload);
    pkt
}

fn sync_payload() -> Vec<u8> {
    let mut v = vec![0x07, 0x07, 0x12, 0x20];
    v.extend(std::iter::repeat_n(0x55, 32));
    v
}

#[derive(Debug, PartialEq, Eq)]
struct RomResponse {
    op: u8,
    val: u32,
    data: Vec<u8>,
    status: u8,
}

fn parse_response(frame: &[u8]) -> Option<RomResponse> {
    if frame.len() < 8 || frame[0] != 0x01 {
        return None;
    }
    let op = frame[1];
    let val = u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]);
    let data = frame[8..].to_vec();
    let status = data.first().copied().unwrap_or(0xFF);
    Some(RomResponse {
        op,
        val,
        data,
        status,
    })
}

/// ESP8266 ROM sector-erase workaround (`esptool ESP8266ROM::get_erase_size`).
pub fn get_erase_size(offset: u32, size: u32) -> u32 {
    const SECTORS_PER_BLOCK: u32 = 16;
    let num_sectors = size.div_ceil(FLASH_SECTOR_SIZE);
    let start_sector = offset / FLASH_SECTOR_SIZE;
    let mut head_sectors = SECTORS_PER_BLOCK - (start_sector % SECTORS_PER_BLOCK);
    if num_sectors < head_sectors {
        head_sectors = num_sectors;
    }
    if num_sectors < 2 * head_sectors {
        num_sectors.div_ceil(2) * FLASH_SECTOR_SIZE
    } else {
        (num_sectors - head_sectors) * FLASH_SECTOR_SIZE
    }
}

/// Parse manifest `flash_offset` hex string (defaulting to `0x0` when omitted).
fn parse_flash_offset(spec: &BoardSpec) -> Result<u32> {
    match spec.flash_offset.as_deref() {
        Some(raw) => crate::device::manifest::parse_hex_u32(raw).map_err(|e| {
            anyhow::anyhow!("invalid flash_offset '{raw}' for board '{}': {e}", spec.id)
        }),
        None => Ok(0x0),
    }
}

pub(crate) fn validate_esp_image(spec: &BoardSpec, image: &[u8]) -> Result<u32> {
    let offset = parse_flash_offset(spec)?;
    anyhow::ensure!(
        image.len() >= 4096,
        "ESP image header or firmware is too small ({} bytes)",
        image.len()
    );
    anyhow::ensure!(
        image.first() == Some(&0xe9),
        "ESP image header must start with 0xE9"
    );
    super::esp_image::validate(spec, image, offset)?;
    Ok(offset)
}

/// Decode ESP32 factory MAC from eFuse `BLK0_RDATA1` (`0x3FF5_A004`, lower 32 bits)
/// and `BLK0_RDATA2` (`0x3FF5_A008`, upper 16 bits in bits 0..15).
pub fn decode_esp32_mac(rdata1: u32, rdata2: u32) -> Option<String> {
    let upper = rdata2 & 0xFFFF;
    if rdata1 == 0 && upper == 0 {
        return None;
    }
    let mac = [
        ((upper >> 8) & 0xFF) as u8,
        (upper & 0xFF) as u8,
        ((rdata1 >> 24) & 0xFF) as u8,
        ((rdata1 >> 16) & 0xFF) as u8,
        ((rdata1 >> 8) & 0xFF) as u8,
        (rdata1 & 0xFF) as u8,
    ];
    Some(format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    ))
}

/// Decode ESP8266 factory MAC from OTP registers `0x3FF0_0050`, `0x3FF0_0054`, and `0x3FF0_005C`.
pub fn decode_esp8266_mac(mac0: u32, mac1: u32, mac3: u32) -> Option<String> {
    if mac0 == 0 && mac1 == 0 && mac3 == 0 {
        return None;
    }
    let oui = if mac3 != 0 {
        [
            ((mac3 >> 16) & 0xFF) as u8,
            ((mac3 >> 8) & 0xFF) as u8,
            (mac3 & 0xFF) as u8,
        ]
    } else {
        match (mac1 >> 16) & 0xFF {
            0 => [0x18, 0xFE, 0x34],
            1 => [0xAC, 0xD0, 0x74],
            _ => return None,
        }
    };
    let mac = [
        oui[0],
        oui[1],
        oui[2],
        ((mac1 >> 8) & 0xFF) as u8,
        (mac1 & 0xFF) as u8,
        ((mac0 >> 24) & 0xFF) as u8,
    ];
    Some(format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    ))
}

/// Timeout budget for a ROM bootloader session.
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub sync_read_ms: u64,
    pub sync_window_ms: u64,
    pub command_ms: u64,
    pub block_ms: u64,
    pub erase_ms_per_mb: u64,
    pub erase_floor_ms: u64,
    pub drain_quiet_ms: u64,
    pub drain_max_ms: u64,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            sync_read_ms: 100,
            sync_window_ms: 3_000,
            command_ms: 3_000,
            block_ms: 3_000,
            erase_ms_per_mb: 30_000,
            erase_floor_ms: 3_000,
            drain_quiet_ms: 60,
            drain_max_ms: 400,
        }
    }
}

/// Transport-agnostic Espressif ROM bootloader session.
pub struct SlipSession<S> {
    io: S,
    pending: Vec<u8>,
    timeouts: Timeouts,
}

impl<S: Read + Write> SlipSession<S> {
    pub fn new(io: S) -> Self {
        Self {
            io,
            pending: Vec::new(),
            timeouts: Timeouts::default(),
        }
    }

    pub fn with_timeouts(io: S, timeouts: Timeouts) -> Self {
        Self {
            io,
            pending: Vec::new(),
            timeouts,
        }
    }

    fn read_frames(&mut self, ms: u64) -> Result<Vec<Vec<u8>>> {
        let end = Instant::now() + Duration::from_millis(ms);
        let mut frames = Vec::new();
        loop {
            let mut scratch = [0u8; 512];
            match self.io.read(&mut scratch) {
                Ok(0) => {}
                Ok(n) => self.pending.extend_from_slice(&scratch[..n]),
                Err(e) if e.kind() == ErrorKind::TimedOut || e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
            loop {
                match slip_decode(&self.pending) {
                    Slip::Frame(payload, used) => {
                        self.pending.drain(..used);
                        frames.push(payload);
                    }
                    Slip::Garbage(used) => {
                        self.pending.drain(..used);
                    }
                    Slip::Incomplete => break,
                }
            }
            if !frames.is_empty() || Instant::now() >= end {
                break;
            }
        }
        Ok(frames)
    }

    fn command(
        &mut self,
        op: u8,
        payload: &[u8],
        checksum: u32,
        timeout_ms: u64,
    ) -> Result<RomResponse> {
        let pkt = slip_encode(&encode_request(op, payload, checksum));
        self.io.write_all(&pkt)?;
        self.io.flush()?;

        let mut skipped = 0;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let now = Instant::now();
            if now >= deadline {
                bail!("ROM command {op:#04x} timed out");
            }
            let remaining = deadline.saturating_duration_since(now).as_millis() as u64;
            let frames = self.read_frames(remaining.max(1))?;
            if frames.is_empty() {
                bail!("no response to opcode {op:#04x} — board silent");
            }
            for frame in frames {
                let Some(resp) = parse_response(&frame) else {
                    continue;
                };
                if resp.op != op {
                    skipped += 1;
                    if skipped > RESPONSE_SKIP_LIMIT {
                        bail!("response flood buried opcode {op:#04x}");
                    }
                    continue;
                }
                if resp.status != 0 {
                    return Err(Rejected {
                        op,
                        status: resp.status,
                        reason: resp.data.get(1).copied().unwrap_or(0),
                    }
                    .into());
                }
                return Ok(resp);
            }
        }
    }

    /// Synchronize with the ROM bootloader and drain the multi-reply SYNC flood.
    pub fn sync(&mut self) -> Result<()> {
        let pkt = slip_encode(&encode_request(SYNC, &sync_payload(), 0));
        let end = Instant::now() + Duration::from_millis(self.timeouts.sync_window_ms);
        while Instant::now() < end {
            let _ = self.io.write_all(&pkt);
            let _ = self.io.flush();
            let frames = self.read_frames(self.timeouts.sync_read_ms)?;
            if frames
                .iter()
                .any(|f| parse_response(f).is_some_and(|r| r.op == SYNC))
            {
                self.drain_flood();
                return Ok(());
            }
        }
        bail!("no ROM SYNC reply — board did not enter download mode")
    }

    fn drain_flood(&mut self) {
        let deadline = Instant::now() + Duration::from_millis(self.timeouts.drain_max_ms);
        let quiet = Duration::from_millis(self.timeouts.drain_quiet_ms);
        let mut last_rx = Instant::now();
        while last_rx.elapsed() < quiet && Instant::now() < deadline {
            let mut scratch = [0u8; 512];
            match self.io.read(&mut scratch) {
                Ok(0) => {}
                Ok(n) => {
                    self.pending.extend_from_slice(&scratch[..n]);
                    last_rx = Instant::now();
                }
                Err(e) if e.kind() == ErrorKind::TimedOut || e.kind() == ErrorKind::WouldBlock => {}
                Err(_) => return,
            }
            while slip_drop(&mut self.pending) {}
        }
        self.pending.clear();
    }

    /// Read one 32-bit memory/register word from the ROM (`READ_REG`).
    /// Retries once on silence because idempotent register reads right after `SYNC`
    /// can lose a single packet on USB-UART bridges with slow FIFO flushes (e.g. FreeBSD `uchcom`).
    pub fn read_reg(&mut self, addr: u32) -> Result<u32> {
        let payload = addr.to_le_bytes();
        let mut last_err = None;
        for attempt in 0..2 {
            match self.command(READ_REG, &payload, 0, self.timeouts.command_ms) {
                Ok(resp) => return Ok(resp.val),
                Err(err) if attempt == 0 => {
                    self.pending.clear();
                    last_err = Some(err);
                }
                Err(err) => return Err(err),
            }
        }
        Err(last_err.unwrap())
    }

    /// Read `CHIP_DETECT_MAGIC_REG` and family-specific factory MAC registers when applicable.
    pub fn read_fingerprint(&mut self) -> Result<ChipFingerprint> {
        let chip_magic = self
            .read_reg(CHIP_DETECT_MAGIC_REG)
            .context("failed to read ROM chip-detect magic register (0x40001000)")?;
        let family = ChipFamily::from_magic(chip_magic);
        let mac_hex = match family {
            ChipFamily::Esp8266 => {
                let mac0 = self.read_reg(ESP8266_OTP_MAC0).ok();
                let mac1 = self.read_reg(ESP8266_OTP_MAC1).ok();
                let mac3 = self.read_reg(ESP8266_OTP_MAC3).ok();
                match (mac0, mac1, mac3) {
                    (Some(m0), Some(m1), Some(m3)) => decode_esp8266_mac(m0, m1, m3),
                    _ => None,
                }
            }
            ChipFamily::Esp32 => {
                let rdata1 = self.read_reg(ESP32_EFUSE_BLK0_RDATA1).ok();
                let rdata2 = self.read_reg(ESP32_EFUSE_BLK0_RDATA2).ok();
                match (rdata1, rdata2) {
                    (Some(r1), Some(r2)) => decode_esp32_mac(r1, r2),
                    _ => None,
                }
            }
            _ => None,
        };
        Ok(ChipFingerprint {
            family,
            chip_magic,
            mac_hex,
        })
    }

    fn spi_attach(&mut self) -> Result<()> {
        let payload = [0u8; 8];
        self.command(SPI_ATTACH, &payload, 0, self.timeouts.command_ms)
            .context("ROM SPI_ATTACH failed")?;
        Ok(())
    }

    fn change_baudrate(&mut self, new_baud: u32) -> Result<()> {
        let mut params = [0u8; 8];
        params[..4].copy_from_slice(&new_baud.to_le_bytes());
        self.command(CHANGE_BAUDRATE, &params, 0, self.timeouts.command_ms)?;
        Ok(())
    }

    fn flash_begin(&mut self, size: u32, offset: u32, erase_workaround: bool) -> Result<u32> {
        let num_blocks = size.div_ceil(FLASH_WRITE_SIZE);
        let erase_size = if erase_workaround {
            get_erase_size(offset, size)
        } else {
            num_blocks * FLASH_WRITE_SIZE
        };
        let t = &self.timeouts;
        let erase_ms = (t.erase_ms_per_mb * u64::from(size) / 1_000_000).max(t.erase_floor_ms);
        let mut params = Vec::with_capacity(16);
        params.extend_from_slice(&erase_size.to_le_bytes());
        params.extend_from_slice(&num_blocks.to_le_bytes());
        params.extend_from_slice(&FLASH_WRITE_SIZE.to_le_bytes());
        params.extend_from_slice(&offset.to_le_bytes());
        self.command(FLASH_BEGIN, &params, 0, erase_ms)?;
        Ok(num_blocks)
    }

    fn flash_block(&mut self, block: &[u8], seq: u32) -> Result<()> {
        let mut payload = Vec::with_capacity(16 + block.len());
        payload.extend_from_slice(&(block.len() as u32).to_le_bytes());
        payload.extend_from_slice(&seq.to_le_bytes());
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(block);
        let checksum = u32::from(xor_checksum(block));

        let mut last = None;
        for _ in 0..WRITE_BLOCK_ATTEMPTS {
            match self.command(FLASH_DATA, &payload, checksum, self.timeouts.block_ms) {
                Ok(_) => return Ok(()),
                // A timeout leaves an uncorrelated reply in flight. FLASH_DATA
                // replies contain no sequence, so only retry an explicit NAK.
                Err(e) if e.is::<Rejected>() => last = Some(e),
                Err(e) => return Err(e.context(format!("block {seq} delivery uncertain"))),
            }
        }
        Err(last.unwrap())
    }

    /// Verify silicon identity, then erase and flash `image` on an already-synced session.
    /// Aborts BEFORE sending `SPI_ATTACH` or `FLASH_BEGIN` on silicon mismatch.
    pub fn flash_after_sync(
        &mut self,
        spec: &BoardSpec,
        image: &[u8],
        progress: &mut dyn FnMut(FlashProgress),
    ) -> Result<ChipFingerprint> {
        if image.is_empty() {
            bail!("cannot flash empty firmware image");
        }
        let fp = self.read_fingerprint()?;
        self.flash_verified(spec, image, fp, progress)
    }

    fn flash_verified(
        &mut self,
        spec: &BoardSpec,
        image: &[u8],
        fp: ChipFingerprint,
        progress: &mut dyn FnMut(FlashProgress),
    ) -> Result<ChipFingerprint> {
        verify_fingerprint(spec, &fp)?;
        let offset = validate_esp_image(spec, image)?;
        progress(FlashProgress::Verified {
            family: fp.family,
            chip_magic: fp.chip_magic,
            mac_hex: fp.mac_hex.clone(),
        });

        if spec.flash_method != "esp-slip" {
            bail!(
                "board '{}' uses flash_method '{}', which is not an ESP SLIP target",
                spec.id,
                spec.flash_method
            );
        }

        if spec.spi_attach {
            self.spi_attach()?;
        }

        progress(FlashProgress::ErasingAndWriting {
            total_bytes: image.len(),
        });
        let total_blocks = self.flash_begin(image.len() as u32, offset, spec.erase_workaround)?;
        for (seq, chunk) in image.chunks(FLASH_WRITE_SIZE as usize).enumerate() {
            let mut block = vec![0xFFu8; FLASH_WRITE_SIZE as usize];
            block[..chunk.len()].copy_from_slice(chunk);
            self.flash_block(&block, seq as u32)?;
            progress(FlashProgress::WritingBlock {
                written_blocks: seq as u32 + 1,
                total_blocks,
            });
        }
        Ok(fp)
    }

    /// Full stream-based ROM session: SYNC, fingerprint verify, erase, and write.
    pub fn flash_stream(
        &mut self,
        spec: &BoardSpec,
        image: &[u8],
        progress: &mut dyn FnMut(FlashProgress),
    ) -> Result<ChipFingerprint> {
        progress(FlashProgress::SyncingRom);
        self.sync()?;
        self.flash_after_sync(spec, image, progress)
    }
}

type LineStep = (Option<bool>, Option<bool>, u64);

/// Reset strategies matching esptool's ClassicReset (standard 50ms, slow-cap 500ms,
/// and RTS-first ordering for Windows CH9102 bridges).
fn download_mode_strategies() -> [&'static [LineStep]; 3] {
    const CLASSIC_FAST: [LineStep; 4] = [
        (Some(false), None, 0),
        (None, Some(true), 100),
        (Some(true), Some(false), 50),
        (Some(false), None, 50),
    ];
    const CLASSIC_SLOW_CAP: [LineStep; 4] = [
        (Some(false), None, 0),
        (None, Some(true), 100),
        (Some(true), Some(false), 500),
        (Some(false), None, 50),
    ];
    const RTS_FIRST_CH9102: [LineStep; 5] = [
        (Some(false), Some(false), 10),
        (Some(false), Some(true), 100),
        (None, Some(false), 5),
        (Some(true), None, 150),
        (Some(false), None, 50),
    ];
    [&CLASSIC_FAST, &CLASSIC_SLOW_CAP, &RTS_FIRST_CH9102]
}

fn run_firmware_script() -> [LineStep; 3] {
    [
        (Some(false), None, 0),   // IO0 high — normal boot
        (None, Some(true), 100),  // EN low — chip in reset
        (None, Some(false), 100), // EN high — chip out of reset
    ]
}

fn apply_line_script(port: &mut dyn SerialPort, script: &[LineStep]) -> Result<()> {
    for &(dtr, rts, ms) in script {
        if let Some(v) = dtr {
            port.write_data_terminal_ready(v)?;
        }
        if let Some(v) = rts {
            port.write_request_to_send(v)?;
        }
        if ms > 0 {
            std::thread::sleep(Duration::from_millis(ms));
        }
    }
    Ok(())
}

fn open_and_sync_port(port_name: &str) -> Result<Box<dyn SerialPort>> {
    match open_and_sync_port_once(port_name) {
        Ok(port) => Ok(port),
        Err(first_err) if is_permission_denied(&first_err) => {
            // Windows CH340 drivers can briefly return ERROR_ACCESS_DENIED on
            // EscapeCommFunction immediately after another handle closes the port.
            std::thread::sleep(Duration::from_millis(250));
            open_and_sync_port_once(port_name)
        }
        Err(err) => Err(err),
    }
}

fn is_permission_denied(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == ErrorKind::PermissionDenied)
            || cause.downcast_ref::<serialport::Error>().is_some_and(|e| {
                matches!(
                    e.kind(),
                    serialport::ErrorKind::Io(ErrorKind::PermissionDenied)
                )
            })
    })
}

fn open_and_sync_port_once(port_name: &str) -> Result<Box<dyn SerialPort>> {
    let mut port = serialport::new(port_name, OPEN_BAUD)
        .dtr_on_open(false)
        .timeout(Duration::from_millis(PORT_TIMEOUT_MS))
        .open()
        .with_context(|| {
            format!("failed to open serial port '{port_name}' (is `suzu serve` or another monitor using it?)")
        })?;

    std::thread::sleep(Duration::from_millis(100));

    let mut last_err = None;
    for strategy in download_mode_strategies() {
        for baud in SYNC_BAUDS {
            let _ = port.set_baud_rate(baud);
            let _ = port.clear(ClearBuffer::Input);
            apply_line_script(&mut *port, strategy)
                .with_context(|| format!("failed to pulse DTR/RTS on '{port_name}'"))?;
            std::thread::sleep(Duration::from_millis(300));
            let _ = port.clear(ClearBuffer::Input);

            let mut session = SlipSession::with_timeouts(
                &mut *port,
                Timeouts {
                    sync_window_ms: 1_500,
                    ..Timeouts::default()
                },
            );
            match session.sync() {
                Ok(()) => {
                    let _ = port.clear(ClearBuffer::Input);
                    // Raise read/write timeout after sync so SLIP-escaped 1 KB
                    // FLASH_DATA writes never trip Windows WriteFile timeout (os error 121).
                    let _ = port.set_timeout(Duration::from_millis(1_000));
                    return Ok(port);
                }
                Err(err) => last_err = Some(err),
            }
        }
    }
    let _ = apply_line_script(&mut *port, &run_firmware_script());
    Err(last_err.unwrap())
}

/// Probe a serial port via ROM bootloader `READ_REG`, then hard-reset back to normal boot.
pub fn fingerprint_port(port_name: &str) -> Result<ChipFingerprint> {
    let mut port = open_and_sync_port(port_name)?;
    let fp_res = SlipSession::new(&mut *port).read_fingerprint();
    let _ = apply_line_script(&mut *port, &run_firmware_script());
    fp_res
}

/// Enter ROM bootloader once, read silicon fingerprint, resolve `(spec, image)` via
/// `resolve`, flash in the same already-synced session, and hard-reset to boot.
///
/// Avoids closing and reopening the serial port between probe and flash (which
/// can trip Windows CH340 driver resets and saves a full bootloader sync cycle).
pub fn flash_port_resolved<'a, F>(
    port_name: &str,
    resolve: F,
    progress: &mut dyn FnMut(FlashProgress),
) -> Result<(&'a BoardSpec, ChipFingerprint, Vec<u8>)>
where
    F: FnOnce(&ChipFingerprint) -> Result<(&'a BoardSpec, Vec<u8>)>,
{
    progress(FlashProgress::SyncingRom);
    let mut port = open_and_sync_port(port_name)?;
    let fp = match SlipSession::new(&mut *port).read_fingerprint() {
        Ok(fp) => fp,
        Err(err) => {
            let _ = apply_line_script(&mut *port, &run_firmware_script());
            return Err(err);
        }
    };
    let (spec, image) = match resolve(&fp) {
        Ok(pair) => pair,
        Err(err) => {
            let _ = apply_line_script(&mut *port, &run_firmware_script());
            return Err(err);
        }
    };
    if spec.spi_attach
        && SlipSession::new(&mut *port)
            .change_baudrate(460_800)
            .is_ok()
    {
        let _ = port.set_baud_rate(460_800);
        std::thread::sleep(Duration::from_millis(50));
        let _ = port.clear(ClearBuffer::Input);
    }
    let res = SlipSession::new(&mut *port).flash_verified(spec, &image, fp, progress);
    if res.is_ok() {
        progress(FlashProgress::ResettingBoard);
    }
    let _ = apply_line_script(&mut *port, &run_firmware_script());
    if res.is_ok() {
        std::thread::sleep(Duration::from_millis(spec.post_reset_delay_ms()));
    }
    res.map(|verified_fp| (spec, verified_fp, image))
}

/// Enter ROM bootloader, verify silicon against `spec`, flash `image`, and hard-reset to boot.
pub fn flash_port(
    port_name: &str,
    spec: &BoardSpec,
    image: &[u8],
    progress: &mut dyn FnMut(FlashProgress),
) -> Result<ChipFingerprint> {
    validate_esp_image(spec, image)?;
    let (_, fp, _) = flash_port_resolved(port_name, |_| Ok((spec, image.to_vec())), progress)?;
    Ok(fp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::flash::{CHIP_MAGIC_ESP32, CHIP_MAGIC_ESP8266};
    use crate::device::manifest::BoardManifest;
    use std::collections::{BTreeMap, VecDeque};

    fn fast_timeouts() -> Timeouts {
        Timeouts {
            sync_read_ms: 5,
            sync_window_ms: 50,
            command_ms: 50,
            block_ms: 50,
            erase_ms_per_mb: 100,
            erase_floor_ms: 50,
            drain_quiet_ms: 2,
            drain_max_ms: 10,
        }
    }

    struct FakeRom {
        rx: VecDeque<u8>,
        tx_buf: Vec<u8>,
        regs: BTreeMap<u32, u32>,
        ops_seen: Vec<u8>,
        flash_begin_calls: Vec<(u32, u32, u32, u32)>,
        written_blocks: Vec<(u32, Vec<u8>)>,
        delayed_block: Option<u32>,
        fail_block_once: Option<u32>,
    }

    impl FakeRom {
        fn new(chip_magic: u32) -> Self {
            let mut regs = BTreeMap::new();
            regs.insert(CHIP_DETECT_MAGIC_REG, chip_magic);
            if chip_magic == CHIP_MAGIC_ESP8266 {
                // OUI 18:fe:34 (mac1[23:16] == 0), tail aa:bb:cc
                regs.insert(ESP8266_OTP_MAC0, 0xCC00_0000);
                regs.insert(ESP8266_OTP_MAC1, 0x0000_AABB);
                regs.insert(ESP8266_OTP_MAC3, 0);
            } else if chip_magic == CHIP_MAGIC_ESP32 {
                // MAC 24:6f:28:aa:bb:cc with upper 16 bits in BLK0_RDATA2[15:0]
                regs.insert(ESP32_EFUSE_BLK0_RDATA1, 0x28AA_BBCC);
                regs.insert(ESP32_EFUSE_BLK0_RDATA2, 0x0000_246F);
            }
            Self {
                rx: VecDeque::new(),
                tx_buf: Vec::new(),
                regs,
                ops_seen: Vec::new(),
                flash_begin_calls: Vec::new(),
                written_blocks: Vec::new(),
                delayed_block: None,
                fail_block_once: None,
            }
        }

        fn push_reply(&mut self, op: u8, val: u32, status: u8) {
            let mut resp = vec![0x01, op, 0x02, 0x00];
            resp.extend_from_slice(&val.to_le_bytes());
            resp.extend_from_slice(&[status, 0x00]);
            self.rx.extend(slip_encode(&resp));
        }
    }

    impl Read for FakeRom {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(self.rx.len());
            for slot in &mut buf[..n] {
                *slot = self.rx.pop_front().unwrap();
            }
            if n == 0 {
                return Err(ErrorKind::TimedOut.into());
            }
            Ok(n)
        }
    }

    impl Write for FakeRom {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.tx_buf.extend_from_slice(buf);
            while let Slip::Frame(frame, used) = slip_decode(&self.tx_buf) {
                self.tx_buf.drain(..used);
                if frame.len() < 8 || frame[0] != 0x00 {
                    continue;
                }
                let op = frame[1];
                let expected_csum = u32::from_le_bytes(frame[4..8].try_into().unwrap());
                let payload = &frame[8..];
                self.ops_seen.push(op);

                match op {
                    SYNC => {
                        for _ in 0..3 {
                            self.push_reply(SYNC, 0, 0);
                        }
                    }
                    READ_REG => {
                        let addr = u32::from_le_bytes(payload[..4].try_into().unwrap());
                        let val = *self.regs.get(&addr).unwrap_or(&0);
                        self.push_reply(READ_REG, val, 0);
                    }
                    SPI_ATTACH => {
                        self.push_reply(SPI_ATTACH, 0, 0);
                    }
                    FLASH_BEGIN => {
                        let erase = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                        let blocks = u32::from_le_bytes(payload[4..8].try_into().unwrap());
                        let bsize = u32::from_le_bytes(payload[8..12].try_into().unwrap());
                        let offset = u32::from_le_bytes(payload[12..16].try_into().unwrap());
                        self.flash_begin_calls.push((erase, blocks, bsize, offset));
                        self.push_reply(FLASH_BEGIN, 0, 0);
                    }
                    FLASH_DATA => {
                        let seq = u32::from_le_bytes(payload[4..8].try_into().unwrap());
                        let data = &payload[16..];
                        assert_eq!(u32::from(xor_checksum(data)), expected_csum);
                        if self.delayed_block == Some(seq) {
                            self.delayed_block = None;
                            continue;
                        }
                        if self.fail_block_once == Some(seq) {
                            self.fail_block_once = None;
                            self.push_reply(FLASH_DATA, 0, 1);
                        } else {
                            self.written_blocks.push((seq, data.to_vec()));
                            self.push_reply(FLASH_DATA, 0, 0);
                        }
                    }
                    other => panic!("unexpected ROM opcode {other:#04x}"),
                }
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn slip_encode_decode_roundtrips_and_discards_boot_noise() {
        let payload = vec![0x00, 0xC0, 0xDB, 0x42, 0xC0];
        let encoded = slip_encode(&payload);
        let mut noisy = b"74880 baud boot noise\r\n".to_vec();
        noisy.extend_from_slice(&encoded);
        noisy.extend_from_slice(b"trailing");

        match slip_decode(&noisy) {
            Slip::Frame(decoded, used) => {
                assert_eq!(decoded, payload);
                assert_eq!(used, b"74880 baud boot noise\r\n".len() + encoded.len());
            }
            other => panic!("expected frame, got {other:?}"),
        }

        let bad_escape = [0xC0, 0xDB, 0x99, 0xC0, 0xAA, 0xC0];
        assert!(matches!(slip_decode(&bad_escape), Slip::Garbage(3)));
    }

    #[test]
    fn read_reg_parses_chip_magic_and_esp8266_mac() {
        let rom = FakeRom::new(CHIP_MAGIC_ESP8266);
        let mut session = SlipSession::with_timeouts(rom, fast_timeouts());
        session.sync().unwrap();
        let fp = session.read_fingerprint().unwrap();
        assert_eq!(fp.family, ChipFamily::Esp8266);
        assert_eq!(fp.chip_magic, CHIP_MAGIC_ESP8266);
        assert_eq!(fp.mac_hex.as_deref(), Some("18:fe:34:aa:bb:cc"));
    }

    #[test]
    fn read_reg_parses_chip_magic_and_esp32_mac() {
        let rom = FakeRom::new(CHIP_MAGIC_ESP32);
        let mut session = SlipSession::with_timeouts(rom, fast_timeouts());
        session.sync().unwrap();
        let fp = session.read_fingerprint().unwrap();
        assert_eq!(fp.family, ChipFamily::Esp32);
        assert_eq!(fp.chip_magic, CHIP_MAGIC_ESP32);
        assert_eq!(fp.mac_hex.as_deref(), Some("24:6f:28:aa:bb:cc"));

        // Non-MAC upper bits in BLK0_RDATA2[31:16] are masked off; all-zero returns None.
        assert_eq!(
            decode_esp32_mac(0x1122_3344, 0xABCD_7C9E).as_deref(),
            Some("7c:9e:11:22:33:44")
        );
        assert_eq!(decode_esp32_mac(0, 0xFFFF_0000), None);
    }

    fn test_image(size: usize, esp32: bool) -> Vec<u8> {
        let mut image = vec![0; size];
        image[..2].copy_from_slice(&[0xe9, 1]);
        let hdr = if esp32 { 24 } else { 8 };
        image[hdr + 4..hdr + 8].copy_from_slice(&((size - hdr - 9) as u32).to_le_bytes());
        image[1024.min(size - 2)] = 0x5a;
        image[size - 1] = 0xef ^ 0x5a;
        image
    }

    #[test]
    fn rejects_truncated_corrupt_and_wrong_board_images_before_erase() {
        let manifest = BoardManifest::embedded();
        for (id, magic, other) in [
            ("esp8266-oled", CHIP_MAGIC_ESP8266, "esp32-tdisplay"),
            ("esp32-tdisplay", CHIP_MAGIC_ESP32, "esp8266-oled"),
        ] {
            let spec = manifest.by_id(id).unwrap();
            let good = crate::device::flash::load_firmware_bytes(spec, None).unwrap();
            validate_esp_image(spec, &good).unwrap();
            let wrong =
                crate::device::flash::load_firmware_bytes(manifest.by_id(other).unwrap(), None)
                    .unwrap();
            let mut corrupt = good.clone();
            corrupt[good.len() - 64] ^= 1;
            for image in [&good[..16], &good[..good.len() - 1], &wrong, &corrupt] {
                let mut session = SlipSession::with_timeouts(FakeRom::new(magic), fast_timeouts());
                assert!(session.flash_stream(spec, image, &mut |_| {}).is_err());
                assert!(!session.io.ops_seen.contains(&SPI_ATTACH));
                assert!(session.io.flash_begin_calls.is_empty());
            }
            let mut bad = spec.clone();
            bad.flash_offset = Some("0xfffff000".into());
            assert!(validate_esp_image(&bad, &good).is_err());
        }
    }

    #[test]
    fn invalid_image_header_stops_before_erase() {
        let manifest = BoardManifest::embedded();
        let spec = manifest.by_id("esp32-tdisplay").unwrap();
        for data in [&[0xe9, 1][..], &[0xaa; 256], &[0; 256]] {
            let mut session =
                SlipSession::with_timeouts(FakeRom::new(CHIP_MAGIC_ESP32), fast_timeouts());
            let error = session.flash_stream(spec, data, &mut |_| {}).unwrap_err();
            assert!(error.to_string().contains("image header"));
            assert!(!session.io.ops_seen.contains(&SPI_ATTACH));
            assert!(session.io.flash_begin_calls.is_empty());
        }
    }

    #[test]
    fn mismatch_aborts_before_any_flash_begin_is_sent() {
        let manifest = BoardManifest::embedded();
        let esp8266 = manifest.by_id("esp8266-oled").unwrap();
        let rom = FakeRom::new(CHIP_MAGIC_ESP32);
        let mut session = SlipSession::with_timeouts(rom, fast_timeouts());
        let image = vec![0xE9u8; 1500];

        let err = session
            .flash_stream(esp8266, &image, &mut |_| {})
            .unwrap_err();
        assert!(err.to_string().contains("silicon mismatch"));
        assert!(session.io.flash_begin_calls.is_empty());
        assert!(session.io.written_blocks.is_empty());
        assert!(!session.io.ops_seen.contains(&FLASH_BEGIN));
        assert!(!session.io.ops_seen.contains(&FLASH_DATA));
    }

    #[test]
    fn short_custom_pack_rejected_before_admission_and_erase() {
        let dir = tempfile::tempdir().unwrap();
        let mut spec = BoardManifest::embedded()
            .by_id("esp8266-oled")
            .unwrap()
            .clone();
        spec.id = "review-esp".into();
        let pack = dir.path().join(&spec.id);
        std::fs::create_dir(&pack).unwrap();
        std::fs::write(pack.join("board.toml"), toml::to_string(&spec).unwrap()).unwrap();
        let image = test_image(1024, false);
        std::fs::write(pack.join(&spec.firmware), &image).unwrap();
        assert!(
            BoardManifest::embedded()
                .with_overlay_dirs(&[dir.path().into()])
                .by_id(&spec.id)
                .is_none()
        );
        assert!(crate::device::update::prepare(&spec, Some(&pack), None).is_err());
        let mut session =
            SlipSession::with_timeouts(FakeRom::new(CHIP_MAGIC_ESP8266), fast_timeouts());
        assert!(session.flash_stream(&spec, &image, &mut |_| {}).is_err());
        assert!(session.io.flash_begin_calls.is_empty());
    }

    #[test]
    fn missing_ack_never_retries_into_the_next_sequence() {
        let mut rom = FakeRom::new(CHIP_MAGIC_ESP8266);
        rom.delayed_block = Some(0);
        let mut session = SlipSession::with_timeouts(rom, fast_timeouts());
        let boards = BoardManifest::embedded();
        let mut custom = boards.by_id("esp8266-oled").unwrap().clone();
        custom.id = "test".into();
        let error = session
            .flash_stream(&custom, &test_image(4096, false), &mut |_| {})
            .unwrap_err();
        session.io.push_reply(FLASH_DATA, 0, 0);
        assert!(error.to_string().contains("uncertain"));
        assert_eq!(
            session
                .io
                .ops_seen
                .iter()
                .filter(|&&op| op == FLASH_DATA)
                .count(),
            1
        );
    }

    #[test]
    fn full_fake_rom_flash_stream_roundtrip_esp8266_and_esp32() {
        let manifest = BoardManifest::embedded();

        // 1. ESP8266 with transient block-1 retry and 0xFF padding
        let mut test = manifest.by_id("esp8266-oled").unwrap().clone();
        test.id = "test".into();
        let esp8266 = &test;
        let mut rom8266 = FakeRom::new(CHIP_MAGIC_ESP8266);
        rom8266.fail_block_once = Some(1);
        let mut session = SlipSession::with_timeouts(rom8266, fast_timeouts());
        let image = test_image(4576, false);

        let mut events = Vec::new();
        let fp = session
            .flash_stream(esp8266, &image, &mut |ev| events.push(ev))
            .unwrap();
        assert_eq!(fp.family, ChipFamily::Esp8266);
        assert!(!session.io.ops_seen.contains(&SPI_ATTACH));
        assert_eq!(
            session.io.flash_begin_calls,
            vec![(get_erase_size(0, 4576), 5, 0x400, 0x0)]
        );
        assert_eq!(session.io.written_blocks.len(), 5);
        assert_eq!(session.io.written_blocks[0].0, 0);
        assert_eq!(session.io.written_blocks[1].0, 1);
        assert_eq!(session.io.written_blocks[1].1[0], 0x5A);
        assert_eq!(session.io.written_blocks[4].1[1023], 0xFF);
        assert!(matches!(events.first(), Some(FlashProgress::SyncingRom)));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, FlashProgress::Verified { .. }))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, FlashProgress::ErasingAndWriting { total_bytes: 4576 }))
        );

        // 2. ESP32 uses manifest spi_attach=true, erase_workaround=false, flash_offset=0x1000
        let mut test = manifest.by_id("esp32-tdisplay").unwrap().clone();
        test.id = "test32".into();
        let esp32 = &test;
        let rom32 = FakeRom::new(CHIP_MAGIC_ESP32);
        let mut session32 = SlipSession::with_timeouts(rom32, fast_timeouts());
        let fp32 = session32
            .flash_stream(esp32, &test_image(4096, true), &mut |_| {})
            .unwrap();
        assert_eq!(fp32.family, ChipFamily::Esp32);
        assert_eq!(fp32.mac_hex.as_deref(), Some("24:6f:28:aa:bb:cc"));
        assert!(session32.io.ops_seen.contains(&SPI_ATTACH));
        assert_eq!(
            session32.io.flash_begin_calls,
            vec![(0x1000, 4, 0x400, 0x1000)]
        );
    }

    #[test]
    fn flash_after_sync_is_driven_purely_by_manifest_fields() {
        let manifest = BoardManifest::embedded();
        let mut custom = manifest.by_id("esp32-tdisplay").unwrap().clone();
        custom.id = "test32".into();
        custom.flash_offset = Some("0x2000".into());
        custom.spi_attach = false;
        custom.erase_workaround = true;

        let rom = FakeRom::new(CHIP_MAGIC_ESP32);
        let mut session = SlipSession::with_timeouts(rom, fast_timeouts());
        session
            .flash_stream(&custom, &test_image(4576, true), &mut |_| {})
            .unwrap();
        assert!(!session.io.ops_seen.contains(&SPI_ATTACH));
        assert_eq!(
            session.io.flash_begin_calls,
            vec![(get_erase_size(0x2000, 4576), 5, 0x400, 0x2000)]
        );

        // Invalid hex flash_offset fails before SPI_ATTACH or FLASH_BEGIN.
        custom.flash_offset = Some("0xZZZZ".into());
        custom.spi_attach = true;
        let rom_err = FakeRom::new(CHIP_MAGIC_ESP32);
        let mut session_err = SlipSession::with_timeouts(rom_err, fast_timeouts());
        let err = session_err
            .flash_stream(&custom, &[0xE9u8; 512], &mut |_| {})
            .unwrap_err();
        assert!(err.to_string().contains("invalid flash_offset"));
        assert!(!session_err.io.ops_seen.contains(&SPI_ATTACH));
        assert!(session_err.io.flash_begin_calls.is_empty());
    }

    #[test]
    fn read_reg_ignores_leading_garbage_bytes_before_slip_frame() {
        /// Streams a leading chunk of non-SLIP boot/SYNC garbage in one `read()`,
        /// followed by the real `READ_REG` SLIP reply in a subsequent `read()`.
        struct ChunkedGarbageRom {
            chunks: Vec<Vec<u8>>,
            idx: usize,
        }
        impl Read for ChunkedGarbageRom {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.idx >= self.chunks.len() {
                    return Err(std::io::Error::new(ErrorKind::TimedOut, "no more chunks"));
                }
                let src = &self.chunks[self.idx];
                self.idx += 1;
                let n = src.len().min(buf.len());
                buf[..n].copy_from_slice(&src[..n]);
                Ok(n)
            }
        }
        impl Write for ChunkedGarbageRom {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut reply = vec![0x01, READ_REG, 0x04, 0x00];
        reply.extend_from_slice(&CHIP_MAGIC_ESP8266.to_le_bytes());
        reply.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
        let slip_reply = slip_encode(&reply);

        // Case 1: garbage arrives in its own read() chunk prior to the SLIP frame.
        let io = ChunkedGarbageRom {
            chunks: vec![b"ets Jan  8 2013\r\n".to_vec(), slip_reply.clone()],
            idx: 0,
        };
        let mut session = SlipSession::with_timeouts(io, fast_timeouts());
        assert_eq!(
            session.read_reg(CHIP_DETECT_MAGIC_REG).unwrap(),
            CHIP_MAGIC_ESP8266
        );

        // Case 2: garbage and valid SLIP frame arrive concatenated in the same read().
        let mut combined = b"\x00\xffboot noise".to_vec();
        combined.extend_from_slice(&slip_reply);
        let io2 = ChunkedGarbageRom {
            chunks: vec![combined],
            idx: 0,
        };
        let mut session2 = SlipSession::with_timeouts(io2, fast_timeouts());
        assert_eq!(
            session2.read_reg(CHIP_DETECT_MAGIC_REG).unwrap(),
            CHIP_MAGIC_ESP8266
        );

        // Case 3: stray trailing 0xC0 from a partial prior SYNC reply immediately precedes
        // the opening 0xC0 of the READ_REG reply (`... 0xC0 0xC0 <payload> 0xC0`).
        let mut back_to_back = vec![0x55, 0x00, 0xC0];
        back_to_back.extend_from_slice(&slip_reply);
        let io3 = ChunkedGarbageRom {
            chunks: vec![back_to_back],
            idx: 0,
        };
        let mut session3 = SlipSession::with_timeouts(io3, fast_timeouts());
        assert_eq!(
            session3.read_reg(CHIP_DETECT_MAGIC_REG).unwrap(),
            CHIP_MAGIC_ESP8266
        );
    }
}
