//! Persistent key-value storage that survives resets and power cycles.
//!
//! The platform reserves the last [`STORAGE_SIZE`] bytes of the internal
//! flash for app data and initializes the service once at boot with
//! [`init_storage`]. Apps then create a [`Storage`] handle, usually with
//! [`Storage::for_app`], and read or write small byte values under string
//! keys.
//!
//! Every handle has its own namespace, so two apps can use the same key
//! without overwriting each other's data. Apps that want to share data, such
//! as a common setting or a message for another app, use the shared namespace
//! from [`Storage::shared`] instead. Values are stored with
//! [`sequential_storage`], which spreads writes across the reserved flash
//! pages for wear leveling and survives power loss during a write.
//!
//! # Core affinity
//!
//! Writing to the internal flash pauses core 1 and runs from RAM on core 0.
//! Apps run on core 0, so they can use this API directly. Calls made from
//! core 1 (for example from a module driver task) return
//! [`StorageError::WrongCore`] for operations that touch the flash.
//!
//! Erasing a flash page blocks core 0 with interrupts disabled for tens of
//! milliseconds, so avoid writing on every frame. Writing only when a value
//! changes (for example a new high score) is the intended use.
//!
//! # Example
//!
//! ```ignore
//! use xpanse_api::storage::Storage;
//!
//! # async fn example() -> Result<(), xpanse_api::storage::StorageError> {
//! let storage = Storage::new("Snake");
//!
//! let mut buf = [0u8; 4];
//! let high_score = match storage.read("high-score", &mut buf).await? {
//!     Some(4) => u32::from_le_bytes(buf),
//!     _ => 0,
//! };
//!
//! storage.write("high-score", &(high_score + 1).to_le_bytes()).await?;
//! # Ok(())
//! # }
//! ```

use core::ops::Range;

use embassy_rp::Peri;
use embassy_rp::flash::{self, Blocking, Flash};
use embassy_rp::peripherals::FLASH;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embedded_storage_async::nor_flash::{ErrorType, MultiwriteNorFlash, NorFlash, ReadNorFlash};
use sequential_storage::cache::{Cache, Uncached};
use sequential_storage::map::{MapConfig, MapStorage};

use crate::app::App;

/// Total size of the console's internal flash in bytes.
pub const FLASH_SIZE: usize = 2 * 1024 * 1024;

/// Bytes at the end of the flash reserved for persistent storage.
///
/// The firmware's linker script must keep program code out of this region.
pub const STORAGE_SIZE: usize = 32 * 1024;

/// Flash offset (from the start of flash) where the storage region begins.
pub const STORAGE_OFFSET: usize = FLASH_SIZE - STORAGE_SIZE;

/// Namespace id of [`Storage::shared`]. Named namespaces never hash to it.
const SHARED_NAMESPACE: u32 = 0;

/// Largest value, in bytes, that can be stored under a single key.
pub const MAX_VALUE_LEN: usize = 1024;

/// Space for the serialized key (8 bytes) plus the largest value, rounded up
/// for word alignment.
const DATA_BUFFER_LEN: usize = MAX_VALUE_LEN + 16;

const STORAGE_RANGE: Range<u32> = STORAGE_OFFSET as u32..FLASH_SIZE as u32;

/// Error returned by storage operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum StorageError {
    /// [`init_storage`] has not been called yet.
    NotInitialized,
    /// The operation was called from core 1. Flash writes are only possible
    /// from core 0, where apps run.
    WrongCore,
    /// The value is longer than [`MAX_VALUE_LEN`].
    ValueTooLarge,
    /// The buffer passed to [`Storage::read`] is shorter than the stored
    /// value. `needed` is the length of the stored value.
    BufferTooSmall {
        /// Length of the stored value in bytes.
        needed: usize,
    },
    /// The storage region is full, even after compacting old entries.
    Full,
    /// The storage contents were corrupted and could not be repaired. The
    /// storage region has been erased so later operations can succeed, which
    /// means all stored values were lost.
    Corrupted,
    /// The flash reported an error.
    Flash,
}

type StorageMap = MapStorage<u64, AsyncFlash, Cache<Uncached, Uncached, Uncached, u64>>;

struct StorageService {
    map: StorageMap,
    data_buffer: [u8; DATA_BUFFER_LEN],
}

static STORAGE: Mutex<CriticalSectionRawMutex, Option<StorageService>> = Mutex::new(None);

/// Initializes the global storage service.
///
/// Called once by the platform at boot. Apps and drivers do not need to call
/// this. Calling it again replaces the previous flash handle.
pub fn init_storage(flash: Peri<'static, FLASH>) {
    let service = StorageService {
        map: MapStorage::new(
            AsyncFlash(Flash::new_blocking(flash)),
            const { MapConfig::new(STORAGE_RANGE) },
            Cache::new_uncached(),
        ),
        data_buffer: [0; DATA_BUFFER_LEN],
    };

    match STORAGE.try_lock() {
        Ok(mut storage) => *storage = Some(service),
        Err(_) => defmt::error!("storage: init raced with an in-progress operation"),
    }
}

/// A namespaced handle to the persistent key-value storage.
///
/// Handles are cheap to copy. All handles created with the same namespace see
/// the same values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, defmt::Format)]
pub struct Storage {
    namespace: u32,
}

impl Storage {
    /// Creates a handle whose keys live in `namespace`.
    ///
    /// Use a name that is unique to your app or driver, such as your crate
    /// name.
    pub const fn new(namespace: &str) -> Self {
        let namespace = match fnv1a(namespace.as_bytes()) {
            // Keep named namespaces out of the shared one.
            SHARED_NAMESPACE => SHARED_NAMESPACE.wrapping_sub(1),
            hash => hash,
        };
        Self { namespace }
    }

    /// Creates a handle to the shared namespace, which every app and driver
    /// can read and write.
    ///
    /// Use it for data that several apps should see, such as a console-wide
    /// setting, or to pass data from one app to another. Pick descriptive key
    /// names, since every user of the shared namespace sees the same keys.
    ///
    /// ```ignore
    /// // App A
    /// Storage::shared().write("player-name", b"Ferris").await?;
    ///
    /// // App B
    /// let mut name = [0u8; 32];
    /// let len = Storage::shared().read("player-name", &mut name).await?;
    /// ```
    pub const fn shared() -> Self {
        Self {
            namespace: SHARED_NAMESPACE,
        }
    }

    /// Creates a handle namespaced by the app's [`App::NAME`].
    ///
    /// ```ignore
    /// const STORAGE: Storage = Storage::for_app::<MyApp>();
    /// ```
    pub const fn for_app<A: App>() -> Self {
        Self::new(A::NAME)
    }

    /// Reads the value stored under `key` into `buf`.
    ///
    /// Returns `Ok(Some(len))` with the length of the value copied to the start
    /// of `buf`, or `Ok(None)` if nothing is stored under `key`.
    ///
    /// # Errors
    ///
    /// Returns [`StorageError::BufferTooSmall`] if `buf` is shorter than the
    /// stored value. `buf` is left unchanged in that case.
    pub async fn read(&self, key: &str, buf: &mut [u8]) -> Result<Option<usize>, StorageError> {
        let key = self.item_key(key);
        let mut guard = STORAGE.lock().await;
        let StorageService { map, data_buffer } =
            guard.as_mut().ok_or(StorageError::NotInitialized)?;

        let value = match map.fetch_item::<&[u8]>(data_buffer, &key).await {
            Ok(value) => value,
            Err(error) => return Err(handle_error(map, error).await),
        };
        match value {
            None => Ok(None),
            Some(value) if value.len() > buf.len() => Err(StorageError::BufferTooSmall {
                needed: value.len(),
            }),
            Some(value) => {
                buf[..value.len()].copy_from_slice(value);
                Ok(Some(value.len()))
            }
        }
    }

    /// Stores `value` under `key`, replacing any previous value.
    ///
    /// # Errors
    ///
    /// Returns [`StorageError::ValueTooLarge`] if `value` is longer than
    /// [`MAX_VALUE_LEN`].
    pub async fn write(&self, key: &str, value: &[u8]) -> Result<(), StorageError> {
        if value.len() > MAX_VALUE_LEN {
            return Err(StorageError::ValueTooLarge);
        }
        let key = self.item_key(key);
        let mut guard = STORAGE.lock().await;
        let StorageService { map, data_buffer } =
            guard.as_mut().ok_or(StorageError::NotInitialized)?;

        match map.store_item(data_buffer, &key, &value).await {
            Ok(()) => Ok(()),
            Err(error) => Err(handle_error(map, error).await),
        }
    }

    /// Removes the value stored under `key`. Removing a missing key is not an
    /// error.
    pub async fn remove(&self, key: &str) -> Result<(), StorageError> {
        let key = self.item_key(key);
        let mut guard = STORAGE.lock().await;
        let StorageService { map, data_buffer } =
            guard.as_mut().ok_or(StorageError::NotInitialized)?;

        match map.remove_item(data_buffer, &key).await {
            Ok(()) => Ok(()),
            Err(error) => Err(handle_error(map, error).await),
        }
    }

    fn item_key(&self, key: &str) -> u64 {
        (u64::from(self.namespace) << 32) | u64::from(fnv1a(key.as_bytes()))
    }
}

async fn handle_error(
    map: &mut StorageMap,
    error: sequential_storage::Error<flash::Error>,
) -> StorageError {
    match error {
        sequential_storage::Error::Storage {
            value: flash::Error::InvalidCore,
            ..
        } => StorageError::WrongCore,
        sequential_storage::Error::Storage { value, .. } => {
            defmt::error!("storage: flash error: {:?}", value);
            StorageError::Flash
        }
        sequential_storage::Error::FullStorage => StorageError::Full,
        sequential_storage::Error::ItemTooBig | sequential_storage::Error::BufferTooSmall(_) => {
            StorageError::ValueTooLarge
        }
        sequential_storage::Error::Corrupted { .. } => {
            defmt::error!("storage: unrecoverable corruption, erasing storage region");
            if let Err(error) = map.erase_all().await {
                defmt::error!("storage: erase after corruption failed: {:?}", error);
            }
            StorageError::Corrupted
        }
        error => {
            defmt::error!("storage: unexpected error: {:?}", error);
            StorageError::Corrupted
        }
    }
}

/// 32-bit FNV-1a hash, used to turn namespaces and keys into fixed-size ids.
const fn fnv1a(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u32;
        hash = hash.wrapping_mul(0x0100_0193);
        i += 1;
    }
    hash
}

/// Async adapter over the blocking RP flash driver.
///
/// Flash reads are memory-mapped and writes must run with interrupts disabled
/// anyway, so the blocking driver is used directly. This avoids reserving a
/// DMA channel for the async driver.
struct AsyncFlash(Flash<'static, FLASH, Blocking, FLASH_SIZE>);

impl ErrorType for AsyncFlash {
    type Error = flash::Error;
}

impl ReadNorFlash for AsyncFlash {
    const READ_SIZE: usize = flash::READ_SIZE;

    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        self.0.blocking_read(offset, bytes)
    }

    fn capacity(&self) -> usize {
        self.0.capacity()
    }
}

impl NorFlash for AsyncFlash {
    const WRITE_SIZE: usize = flash::WRITE_SIZE;
    const ERASE_SIZE: usize = flash::ERASE_SIZE;

    async fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        self.0.blocking_erase(from, to)
    }

    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        self.0.blocking_write(offset, bytes)
    }
}

impl MultiwriteNorFlash for AsyncFlash {}
