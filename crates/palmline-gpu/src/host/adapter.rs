//! Which card the host device is made on, chosen once ([`chosen`]) and asked by every part that
//! needs "the card" before the device is there (Streamline's support check, the PC's description
//! for the recommendations, the NVIDIA architecture).
//!
//! The cards are those DXGI lists in Windows' high-performance order, the software adapter left
//! out. On each a D3D12 device is made for the question and dropped at once: whether it can be
//! the host's at all (feature level 12_0 and D3D12 enhanced barriers, [`super::device`]'s
//! `enhanced_barriers`) and whether it shares the PC's memory (`D3D12_FEATURE_ARCHITECTURE1.UMA`,
//! a card built into the processor; under Wine also guessed from DXGI's sizes, as vkd3d-proton
//! shows such a card with memory of its own).
//!
//! The choice ([`pick`]):
//! - `PALMLINE_D3D12_ADAPTER=<name>`: the card of that name (any case, the whole name or a part
//!   of it), if it can be the host's; else said, and the next rule;
//! - else the strongest card ([`rank`]): one with memory of its own before one built into the
//!   processor, then the one with the most memory of its own, then Windows' order. Windows' own
//!   first card is not taken by itself: a PC whose Windows puts the processor's graphics first
//!   (its "default high-performance GPU", or a preference for the program) ran on that;
//! - `PALMLINE_ADAPTER_ORDER=windows`: Windows' order alone, the first card that can be the
//!   host's (as before this choice).
//!
//! The cards seen and the choice are said once in the log.

use std::sync::OnceLock;

use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;

/// What is known of one card for the choice.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Seen {
    /// Its name as DXGI gives it.
    pub name: String,
    pub vendor: u32,
    pub device_id: u32,
    /// Its LUID: low part, high part.
    pub luid: (u32, i32),
    /// Memory of its own (DXGI's dedicated video memory), in MB.
    pub dedicated_mb: u64,
    /// Whether it shares the PC's memory (built into the processor); `None` where no device
    /// could be made to ask.
    pub integrated: Option<bool>,
    /// Why it cannot be the host's; `None` where it can.
    pub unfit: Option<String>,
}

impl Seen {
    pub(crate) fn luid(&self) -> LUID {
        LUID { LowPart: self.luid.0, HighPart: self.luid.1 }
    }

    /// The card in a few words for the log.
    fn said(&self) -> String {
        let kind = match self.integrated {
            Some(true) => "shares the PC's memory",
            Some(false) => "memory of its own",
            None => "memory not asked",
        };
        let fit = match &self.unfit {
            None => String::new(),
            Some(why) => format!(", cannot be the host's: {why}"),
        };
        format!("{} (vendor {:#06x}, {} MB, {kind}{fit})", self.name, self.vendor, self.dedicated_mb)
    }
}

/// Why the card chosen is the one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// Named by `PALMLINE_D3D12_ADAPTER`.
    Asked,
    /// The strongest of those that can be the host's ([`rank`]).
    Strongest,
    /// The first of Windows' order that can be the host's (`PALMLINE_ADAPTER_ORDER=windows`).
    WindowsOrder,
}

/// The choice: the cards seen (in Windows' order), the one chosen, and the order in which the
/// others follow should a device on it not be made after all.
#[derive(Clone, Debug)]
pub(crate) struct Choice {
    pub seen: Vec<Seen>,
    /// Places in `seen`: the one chosen first.
    pub order: Vec<usize>,
}

impl Choice {
    /// The card chosen.
    pub(crate) fn card(&self) -> &Seen {
        &self.seen[self.order[0]]
    }
}

/// The places of the cards that can be the host's, the strongest first: a card with memory of
/// its own before one that shares the PC's memory (a card not asked counts as one of its own),
/// then the one with more memory of its own, then the list's (Windows') order. With
/// `windows_order`, the list's order alone.
pub(crate) fn rank(cards: &[Seen], windows_order: bool) -> Vec<usize> {
    let mut at: Vec<usize> = (0..cards.len()).filter(|&i| cards[i].unfit.is_none()).collect();
    if !windows_order {
        at.sort_by_key(|&i| (cards[i].integrated == Some(true), std::cmp::Reverse(cards[i].dedicated_mb), i));
    }
    at
}

/// Which of the cards named `names` the name `wanted` asks for: the first whose name it is
/// (any case), else the first whose name holds it. `None` for an empty name or none that
/// matches.
pub(crate) fn pick_adapter(wanted: &str, names: &[String]) -> Option<usize> {
    let wanted = wanted.trim().to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let names: Vec<String> = names.iter().map(|n| n.trim().to_lowercase()).collect();
    names.iter().position(|n| *n == wanted).or_else(|| names.iter().position(|n| n.contains(&wanted)))
}

/// The choice among `cards` (Windows' order), with `asked` (`PALMLINE_D3D12_ADAPTER`) and
/// `windows_order` (`PALMLINE_ADAPTER_ORDER=windows`): the order of the cards to make the
/// device on, the one chosen first, why, and what is to be said of a name that did not count.
/// `None` where no card can be the host's.
pub(crate) fn pick(cards: &[Seen], asked: Option<&str>, windows_order: bool) -> (Option<(Vec<usize>, Why)>, Option<String>) {
    let mut order = rank(cards, windows_order);
    let mut note = None;
    if let Some(wanted) = asked.map(str::trim).filter(|w| !w.is_empty()) {
        let names: Vec<String> = cards.iter().map(|c| c.name.clone()).collect();
        match pick_adapter(wanted, &names) {
            Some(i) if cards[i].unfit.is_none() => {
                order.retain(|&j| j != i);
                order.insert(0, i);
                return (Some((order, Why::Asked)), None);
            }
            Some(i) => {
                note = Some(format!(
                    "PALMLINE_D3D12_ADAPTER={wanted} names {}, which cannot be the host's ({}); the strongest card instead",
                    cards[i].name,
                    cards[i].unfit.as_deref().unwrap_or("?")
                ));
            }
            None => note = Some(format!("PALMLINE_D3D12_ADAPTER={wanted} names none of the cards seen; the strongest card instead")),
        }
    }
    let why = if windows_order { Why::WindowsOrder } else { Why::Strongest };
    ((!order.is_empty()).then_some((order, why)), note)
}

/// Whether `PALMLINE_ADAPTER_ORDER` asks for Windows' order (`windows`).
fn windows_order_asked(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim().eq_ignore_ascii_case("windows"))
}

/// The cards DXGI lists, in Windows' high-performance order (its plain list where that order
/// cannot be asked), the software adapter left out, each asked on a device made for the
/// question and dropped at once.
fn look() -> Vec<Seen> {
    let mut adapters: Vec<IDXGIAdapter1> = Vec::new();
    // SAFETY: plain factory and adapter queries.
    unsafe {
        if let Ok(factory) = CreateDXGIFactory2::<IDXGIFactory6>(DXGI_CREATE_FACTORY_FLAGS(0)) {
            let mut i = 0;
            while let Ok(a) = factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(i, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE) {
                adapters.push(a);
                i += 1;
            }
        }
        if adapters.is_empty()
            && let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>()
        {
            let mut i = 0;
            while let Ok(a) = factory.EnumAdapters1(i) {
                adapters.push(a);
                i += 1;
            }
        }
    }
    let mut seen = Vec::new();
    for adapter in adapters {
        // SAFETY: a live adapter's description.
        let Ok(d) = (unsafe { adapter.GetDesc1() }) else { continue };
        if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        let end = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
        let mut card = Seen {
            name: String::from_utf16_lossy(&d.Description[..end]).trim().to_owned(),
            vendor: d.VendorId,
            device_id: d.DeviceId,
            luid: (d.AdapterLuid.LowPart, d.AdapterLuid.HighPart),
            dedicated_mb: (d.DedicatedVideoMemory as u64) >> 20,
            integrated: None,
            unfit: None,
        };
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: a device made on a live adapter, dropped at the end of this round.
        let made = unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device) };
        match (made, device) {
            (Ok(()), Some(device)) => {
                let uma = uma(&device);
                let wine_apu = super::mapped::on_wine()
                    && super::device::wine_apu_guess(d.VendorId, d.DedicatedVideoMemory as u64, d.SharedSystemMemory as u64);
                card.integrated = uma.map(|u| u || wine_apu).or(wine_apu.then_some(true));
                card.unfit = if microsoft_renderer(d.VendorId) && !software_allowed() {
                    Some("Microsoft's software renderer (Basic Render Driver), far too slow for the title; PALMLINE_ALLOW_SOFTWARE_HOST=1 takes it".to_owned())
                } else {
                    super::device::enhanced_barriers(&device).err().map(|e| refusal(&e))
                };
            }
            (Ok(()), None) => card.unfit = Some("no D3D12 device at feature level 12_0".to_owned()),
            (Err(e), _) => card.unfit = Some(format!("no D3D12 device at feature level 12_0: {}", refusal(&e))),
        }
        seen.push(card);
    }
    seen
}

/// Microsoft's vendor id: its Basic Render Driver (WARP behind a display adapter when a card's own
/// driver is missing or cannot serve) is listed like a card, without the software flag.
const MICROSOFT_VENDOR: u32 = 0x1414;

/// Whether a card is Microsoft's own renderer rather than a graphics card.
fn microsoft_renderer(vendor: u32) -> bool {
    vendor == MICROSOFT_VENDOR
}

/// Whether `PALMLINE_ALLOW_SOFTWARE_HOST=1` lets Microsoft's renderer be the host (for tests only).
fn software_allowed() -> bool {
    std::env::var("PALMLINE_ALLOW_SOFTWARE_HOST").is_ok_and(|v| v.trim() == "1")
}

/// An error as the log says a card's refusal: its text and its HRESULT.
pub(crate) fn refusal(e: &windows::core::Error) -> String {
    let text = e.message().to_string();
    let code = e.code().0 as u32;
    if text.trim().is_empty() { format!("HRESULT {code:#010x}") } else { format!("{} (HRESULT {code:#010x})", text.trim()) }
}

/// Whether the device's card shares the PC's memory (`D3D12_FEATURE_ARCHITECTURE1`, else
/// `D3D12_FEATURE_ARCHITECTURE`); `None` where the device does not say.
fn uma(device: &ID3D12Device) -> Option<bool> {
    let mut arch1 = D3D12_FEATURE_DATA_ARCHITECTURE1::default();
    // SAFETY: writes `arch1` of the given size.
    if unsafe { device.CheckFeatureSupport(D3D12_FEATURE_ARCHITECTURE1, (&raw mut arch1).cast(), size_of_val(&arch1) as u32) }.is_ok() {
        return Some(arch1.UMA.as_bool());
    }
    let mut arch = D3D12_FEATURE_DATA_ARCHITECTURE::default();
    // SAFETY: writes `arch` of the given size.
    unsafe { device.CheckFeatureSupport(D3D12_FEATURE_ARCHITECTURE, (&raw mut arch).cast(), size_of_val(&arch) as u32) }
        .is_ok()
        .then_some(arch.UMA.as_bool())
}

static CHOICE: OnceLock<Option<Choice>> = OnceLock::new();
/// The cards seen, as the log says them ([`chosen`]).
static SEEN: OnceLock<String> = OnceLock::new();

/// The card the host device is made on, chosen at the first call (the cards are asked then,
/// [`look`]) and said in the log; `None` where no card can be the host's (the device is then
/// tried on Windows' default card, which says why not).
pub(crate) fn chosen() -> Option<&'static Choice> {
    CHOICE
        .get_or_init(|| {
            let seen = look();
            let asked = std::env::var("PALMLINE_D3D12_ADAPTER").ok();
            let windows = windows_order_asked(std::env::var("PALMLINE_ADAPTER_ORDER").ok().as_deref());
            let (picked, note) = pick(&seen, asked.as_deref(), windows);
            let list = seen.iter().map(Seen::said).collect::<Vec<_>>().join("; ");
            tracing::info!(cards = seen.len(), "host device: cards seen: {list}");
            let _ = SEEN.set(if list.is_empty() { "none".to_owned() } else { list });
            if let Some(note) = note {
                tracing::warn!("host device: {note}");
            }
            let Some((order, why)) = picked else {
                tracing::warn!("host device: none of the cards seen can be the host's; Windows' default card is tried");
                return None;
            };
            let choice = Choice { seen, order };
            let card = choice.card();
            let because = match why {
                Why::Asked => "named by PALMLINE_D3D12_ADAPTER",
                Why::Strongest => "the strongest (memory of its own first, then the most of it); PALMLINE_D3D12_ADAPTER can name another",
                Why::WindowsOrder => "the first of Windows' order (PALMLINE_ADAPTER_ORDER=windows)",
            };
            tracing::info!(
                adapter = %card.name,
                vendor = format_args!("{:#06x}", card.vendor),
                vram_mb = card.dedicated_mb,
                "host device: the card chosen: {} ({because})",
                card.name
            );
            Some(choice)
        })
        .as_ref()
}

/// The cards seen as the log says them, once [`chosen`] has looked.
pub(crate) fn seen_said() -> Option<&'static str> {
    SEEN.get().map(String::as_str)
}

/// The choice if it was made already ([`chosen`]), without making it.
pub(crate) fn made() -> Option<&'static Choice> {
    CHOICE.get().and_then(Option::as_ref)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microsofts_renderer_is_not_a_card() {
        assert!(microsoft_renderer(0x1414));
        for vendor in [0x10de, 0x1002, 0x8086] {
            assert!(!microsoft_renderer(vendor));
        }
    }

    fn card(name: &str, mb: u64, integrated: Option<bool>, unfit: bool) -> Seen {
        Seen {
            name: name.to_owned(),
            dedicated_mb: mb,
            integrated,
            unfit: unfit.then(|| "no enhanced barriers".to_owned()),
            ..Seen::default()
        }
    }

    #[test]
    fn a_card_of_its_own_goes_before_the_processors_whatever_windows_lists_first() {
        // The player's PC: Windows lists the processor's graphics first.
        let cards = [card("AMD Radeon(TM) Graphics", 512, Some(true), false), card("NVIDIA GeForce RTX 4090", 24_564, Some(false), false)];
        assert_eq!(rank(&cards, false), vec![1, 0]);
        assert_eq!(rank(&cards, true), vec![0, 1]);
        // Integrated with a large carve-out (UMA frame buffer set high) still goes after.
        let cards = [card("AMD Radeon(TM) Graphics", 16_384, Some(true), false), card("NVIDIA GeForce GTX 1660", 6_144, Some(false), false)];
        assert_eq!(rank(&cards, false), vec![1, 0]);
    }

    #[test]
    fn the_most_memory_of_its_own_then_windows_order() {
        let cards = [
            card("NVIDIA GeForce GTX 1060", 6_144, Some(false), false),
            card("NVIDIA GeForce RTX 4090", 24_564, Some(false), false),
            card("Intel(R) Arc(TM) A380", 6_144, Some(false), false),
        ];
        assert_eq!(rank(&cards, false), vec![1, 0, 2]);
        // A card not asked counts as one of its own, by its memory.
        let cards = [card("Intel(R) UHD Graphics 770", 128, Some(true), false), card("Some card", 8_192, None, false)];
        assert_eq!(rank(&cards, false), vec![1, 0]);
    }

    #[test]
    fn a_card_that_cannot_be_the_hosts_is_left_out() {
        let cards = [card("NVIDIA GeForce RTX 4090", 24_564, Some(false), true), card("AMD Radeon(TM) Graphics", 512, Some(true), false)];
        assert_eq!(rank(&cards, false), vec![1]);
        assert_eq!(rank(&[card("only", 1, None, true)], false), Vec::<usize>::new());
        assert_eq!(rank(&[], false), Vec::<usize>::new());
    }

    #[test]
    fn a_named_card_wins_and_a_wrong_name_is_said() {
        let cards = [
            card("AMD Radeon(TM) Graphics", 512, Some(true), false),
            card("NVIDIA GeForce RTX 4090", 24_564, Some(false), false),
            card("NVIDIA GeForce GTX 1060", 6_144, Some(false), true),
        ];
        // Unset: the strongest.
        assert_eq!(pick(&cards, None, false), (Some((vec![1, 0], Why::Strongest)), None));
        assert_eq!(pick(&cards, Some("  "), false).0, Some((vec![1, 0], Why::Strongest)));
        // The player's choice, even of the weaker card; the others follow as ranked.
        assert_eq!(pick(&cards, Some("radeon"), false), (Some((vec![0, 1], Why::Asked)), None));
        assert_eq!(pick(&cards, Some("NVIDIA GeForce RTX 4090"), false).0, Some((vec![1, 0], Why::Asked)));
        // A name of no card, or of one that cannot be the host's: said, and the strongest.
        let (picked, note) = pick(&cards, Some("RTX 5090"), false);
        assert_eq!(picked, Some((vec![1, 0], Why::Strongest)));
        assert!(note.is_some_and(|n| n.contains("names none")));
        let (picked, note) = pick(&cards, Some("GTX 1060"), false);
        assert_eq!(picked, Some((vec![1, 0], Why::Strongest)));
        assert!(note.is_some_and(|n| n.contains("cannot be the host's")));
        // Windows' order asked.
        assert_eq!(pick(&cards, None, true).0, Some((vec![0, 1], Why::WindowsOrder)));
        // No card fit.
        assert_eq!(pick(&[card("x", 1, None, true)], None, false).0, None);
    }

    #[test]
    fn windows_order_is_asked_by_its_word() {
        assert!(windows_order_asked(Some("windows")));
        assert!(windows_order_asked(Some(" Windows ")));
        assert!(!windows_order_asked(Some("strongest")));
        assert!(!windows_order_asked(Some("")));
        assert!(!windows_order_asked(None));
    }

    #[test]
    fn an_adapter_is_picked_by_its_whole_name_first_then_by_a_part() {
        let names = ["NVIDIA GeForce RTX 4090 D", "AMD Radeon(TM) Graphics", "NVIDIA GeForce RTX 4090", "Intel(R) Arc(TM) B580 Graphics"]
            .map(str::to_owned);
        assert_eq!(pick_adapter("NVIDIA GeForce RTX 4090", &names), Some(2));
        assert_eq!(pick_adapter("nvidia geforce rtx 4090 d", &names), Some(0));
        assert_eq!(pick_adapter("radeon", &names), Some(1));
        assert_eq!(pick_adapter("  Arc(TM) B580 ", &names), Some(3));
        assert_eq!(pick_adapter("RTX 5090", &names), None);
        assert_eq!(pick_adapter("", &names), None);
        assert_eq!(pick_adapter("radeon", &[]), None);
    }
}
