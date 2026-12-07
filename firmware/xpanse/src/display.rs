//! ST7789 display driver.
//!
//! mipidsi initializes the panel (reset, init sequence, rotation, color
//! inversion). After that [`Lcd`] sends pixels itself: it sets the address
//! window with blocking 8-bit writes, then switches the SPI to 16-bit frames
//! and streams the pixels straight from the framebuffer with DMA. With 16-bit
//! frames each RGB565 pixel goes out high byte first, the order the panel
//! expects, so no conversion or copy is needed. While a transfer runs the
//! caller only awaits, so other futures on the core (apps) keep running.

use core::sync::atomic::{Ordering, compiler_fence};

use embassy_rp::{
    Peri,
    gpio::{AnyPin, Level, Output},
    pac,
    peripherals::{DMA_CH15, PIN_34, PIN_35, SPI0},
    spi::{self, Blocking, Spi},
};
use embassy_time::{Delay, Timer};
use embedded_hal::digital::{ErrorType, OutputPin};
use embedded_hal_bus::spi::{ExclusiveDevice, NoDelay};
use mipidsi::interface::SpiInterface;
use mipidsi::{
    Builder,
    models::ST7789,
    options::{ColorInversion, Orientation, Rotation},
};
use slint::platform::software_renderer::Rgb565Pixel;

pub const HIGHT: u16 = 240;
pub const WIDTH: u16 = 320;
const PANEL_WIDTH: u16 = 240;
const PANEL_HEIGHT: u16 = 320;

/// Requested SPI clock. The RP2350 SPI divides clk_peri (150 MHz, fed from
/// PLL_SYS so it stays put when clk_sys is slowed) by an even number, so this
/// gives 37.5 MHz: the fastest rate within the ST7789's 62.5 MHz write limit.
/// 75 MHz would halve transfer times but is out of spec.
const SPI_FREQUENCY: u32 = 62_500_000;

/// DMA channel reserved for the display (taken out of the bus allocator's pool).
const DMA_CHANNEL: usize = 15;

/// How often a running transfer is checked for completion.
const DMA_POLL_US: u64 = 100;

#[derive(Debug, Clone, Copy, defmt::Format)]
pub enum InitError {
    CsError,
    MipiError,
}

type SpiBus = Spi<'static, SPI0, Blocking>;
type SpiDevice = ExclusiveDevice<SpiBus, NoCs, NoDelay>;

/// Chip select for mipidsi during init: the real CS pin is held low the whole
/// time, since the panel is the only device on this bus.
struct NoCs;

impl ErrorType for NoCs {
    type Error = core::convert::Infallible;
}

impl OutputPin for NoCs {
    fn set_low(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }

    fn set_high(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// The initialized panel.
pub struct Lcd {
    spi: SpiDevice,
    dc: Output<'static>,
    _cs: Output<'static>,
    _rst: Option<Output<'static>>,
    _dma: Peri<'static, DMA_CH15>,
    /// Source of `fill`: the DMA reads it repeatedly, so it must stay put
    /// while the transfer runs.
    fill_color: u16,
}

pub fn init_display(
    spi: Peri<'static, SPI0>,
    clk: Peri<'static, PIN_34>,
    mosi: Peri<'static, PIN_35>,
    rst: Peri<'static, AnyPin>,
    display_cs: Peri<'static, AnyPin>,
    dcx: Peri<'static, AnyPin>,
    dma: Peri<'static, DMA_CH15>,
    buffer: &'static mut [u8],
) -> Result<Lcd, InitError> {
    let mut display_config = spi::Config::default();
    display_config.frequency = SPI_FREQUENCY;
    display_config.phase = spi::Phase::CaptureOnSecondTransition;
    display_config.polarity = spi::Polarity::IdleHigh;

    let spi = Spi::new_blocking_txonly(spi, clk, mosi, display_config);

    let dcx = Output::new(dcx, Level::Low);
    let rst = Output::new(rst, Level::Low);
    let display_cs = Output::new(display_cs, Level::Low);

    let display_spi = ExclusiveDevice::new_no_delay(spi, NoCs).map_err(|e| {
        defmt::error!("cs error: {:?}", e);
        InitError::CsError
    })?;

    let di = SpiInterface::new(display_spi, dcx, buffer);

    let display = Builder::new(ST7789, di)
        .display_size(PANEL_WIDTH, PANEL_HEIGHT)
        .reset_pin(rst)
        .orientation(Orientation::new().rotate(Rotation::Deg90))
        .invert_colors(ColorInversion::Inverted)
        .init(&mut Delay)
        .map_err(|_| InitError::MipiError)?;

    // From here on pixels are sent by `Lcd`. With this panel size the
    // rotated address window has no offsets, so window coordinates are
    // screen coordinates.
    let (di, _model, rst) = display.release();
    let (spi, dc) = di.release();
    Ok(Lcd {
        spi,
        dc,
        _cs: display_cs,
        _rst: rst,
        _dma: dma,
        fill_color: 0,
    })
}

impl Lcd {
    /// Sends `pixels` (row-major, `width * height` of them) to the rectangle
    /// at (`x`, `y`).
    ///
    /// The DMA reads `pixels` after this function has started awaiting, so
    /// the memory must stay valid until it returns. Writes to it in the
    /// meantime may or may not make it to the screen.
    pub async fn write_pixels(
        &mut self,
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        pixels: &'static [Rgb565Pixel],
    ) {
        let count = usize::from(width) * usize::from(height);
        if count == 0 {
            return;
        }
        let pixels = &pixels[..count];
        self.set_window(x, y, width, height);
        self.stream(pixels.as_ptr() as *const u16, count, true)
            .await;
    }

    /// Fills the rectangle at (`x`, `y`) with one RGB565 color.
    pub async fn fill(&mut self, x: u16, y: u16, width: u16, height: u16, color: u16) {
        let count = usize::from(width) * usize::from(height);
        if count == 0 {
            return;
        }
        self.fill_color = color;
        self.set_window(x, y, width, height);
        let source = &self.fill_color as *const u16;
        self.stream(source, count, false).await;
    }

    /// Sets the address window and starts a memory write (CASET, RASET,
    /// RAMWR). Leaves DC high for the pixel data.
    fn set_window(&mut self, x: u16, y: u16, width: u16, height: u16) {
        let x_end = x + width - 1;
        let y_end = y + height - 1;
        self.command(
            0x2a,
            &[(x >> 8) as u8, x as u8, (x_end >> 8) as u8, x_end as u8],
        );
        self.command(
            0x2b,
            &[(y >> 8) as u8, y as u8, (y_end >> 8) as u8, y_end as u8],
        );
        self.command(0x2c, &[]);
        self.dc.set_high();
    }

    fn command(&mut self, command: u8, params: &[u8]) {
        let spi = self.spi.bus_mut();
        self.dc.set_low();
        let _ = spi.blocking_write(&[command]);
        if !params.is_empty() {
            self.dc.set_high();
            let _ = spi.blocking_write(params);
        }
    }

    /// Streams `count` 16-bit pixels from `source` to the SPI with DMA, in
    /// 16-bit SPI frames. With `increment` false the same pixel is repeated.
    ///
    /// Cancel-safe: if the future is dropped before the transfer finishes
    /// (the UI loop is dropped as soon as an app returns), the transfer is
    /// aborted and the SPI is put back into command mode, so the next
    /// command reaches the panel intact.
    async fn stream(&mut self, source: *const u16, count: usize, increment: bool) {
        let transfer = Transfer::start(source, count, increment);
        while transfer.is_busy() {
            Timer::after_micros(DMA_POLL_US).await;
        }
    }
}

/// A DMA transfer from memory to the SPI. Dropping it stops the transfer if
/// it is still running and restores the SPI for 8-bit commands.
struct Transfer;

impl Transfer {
    fn start(source: *const u16, count: usize, increment: bool) -> Self {
        let spi = pac::SPI0;
        set_frame_bits(16);
        spi.dmacr().write(|w| w.set_txdmae(true));

        let channel = pac::DMA.ch(DMA_CHANNEL);
        channel.read_addr().write_value(source as u32);
        channel.write_addr().write_value(spi.dr().as_ptr() as u32);
        channel.trans_count().write(|w| {
            w.set_mode(0.into());
            w.set_count(count as u32);
        });
        compiler_fence(Ordering::SeqCst);
        channel.ctrl_trig().write(|w| {
            w.set_treq_sel(pac::dma::vals::TreqSel::SPI0_TX);
            w.set_data_size(pac::dma::vals::DataSize::SIZE_HALFWORD);
            w.set_incr_read(increment);
            w.set_incr_write(false);
            w.set_chain_to(DMA_CHANNEL as u8);
            w.set_irq_quiet(true);
            w.set_en(true);
        });
        compiler_fence(Ordering::SeqCst);
        Transfer
    }

    fn is_busy(&self) -> bool {
        pac::DMA.ch(DMA_CHANNEL).ctrl_trig().read().busy()
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        if self.is_busy() {
            let mask = 1 << DMA_CHANNEL;
            pac::DMA.chan_abort().write(|w| w.set_chan_abort(mask));
            while pac::DMA.chan_abort().read().chan_abort() & mask != 0 {}
        }
        compiler_fence(Ordering::SeqCst);

        // Let the last frames leave the FIFO, then drop what the unused RX
        // side collected and go back to 8-bit frames for commands.
        let spi = pac::SPI0;
        while spi.sr().read().bsy() {}
        spi.dmacr().write(|w| w.set_txdmae(false));
        while spi.sr().read().rne() {
            let _ = spi.dr().read();
        }
        spi.icr().write(|w| w.set_roric(true));
        set_frame_bits(8);
    }
}

/// Sets the SPI data size. The SPI must be idle.
fn set_frame_bits(bits: u8) {
    let spi = pac::SPI0;
    spi.cr1().modify(|w| w.set_sse(false));
    spi.cr0().modify(|w| w.set_dss(bits - 1));
    spi.cr1().modify(|w| w.set_sse(true));
}
