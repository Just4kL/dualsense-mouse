//! PS1 SPU reverb configuration: documented presets and register snapshot.
//!
//! The reverb itself is a stereo Schroeder network that works inside SPU RAM
//! in the area `[ESA*8, 0x80000)`.  The preset numbers below are the public
//! PSX-SPX examples for the 32 reverb registers at `0x1F80_1DC0..0x1F80_1DFE`
//! (documented hardware/BIOS parameter sets, not code from an emulator).

use super::registers::*;

/// Documented reverb work-area presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReverbPreset {
    /// Dummy work area, reverb registers cleared.
    Off,
    /// Small room ("Room").
    Room,
    /// Studio Small.
    StudioSmall,
    /// Studio Medium.
    StudioMedium,
    /// Studio Large.
    StudioLarge,
    /// Concert hall.
    Hall,
    /// Half Echo.
    HalfEcho,
    /// Space Echo.
    SpaceEcho,
    /// Chaos Echo (almost infinite).
    ChaosEcho,
    /// Delay (one-shot echo).
    Delay,
}

impl ReverbPreset {
    /// All presets in documentation order.
    pub const ALL: [ReverbPreset; 10] = [
        ReverbPreset::Off,
        ReverbPreset::Room,
        ReverbPreset::StudioSmall,
        ReverbPreset::StudioMedium,
        ReverbPreset::StudioLarge,
        ReverbPreset::Hall,
        ReverbPreset::HalfEcho,
        ReverbPreset::SpaceEcho,
        ReverbPreset::ChaosEcho,
        ReverbPreset::Delay,
    ];

    /// Human-readable preset name.
    pub const fn name(self) -> &'static str {
        match self {
            ReverbPreset::Off => "Off",
            ReverbPreset::Room => "Room",
            ReverbPreset::StudioSmall => "Studio Small",
            ReverbPreset::StudioMedium => "Studio Medium",
            ReverbPreset::StudioLarge => "Studio Large",
            ReverbPreset::Hall => "Hall",
            ReverbPreset::HalfEcho => "Half Echo",
            ReverbPreset::SpaceEcho => "Space Echo",
            ReverbPreset::ChaosEcho => "Chaos Echo",
            ReverbPreset::Delay => "Delay",
        }
    }

    /// Work-area size in bytes as listed with the public preset examples.
    pub const fn size_bytes(self) -> u32 {
        match self {
            ReverbPreset::Off => 0x10,
            ReverbPreset::Room => 0x26C0,
            ReverbPreset::StudioSmall => 0x1F40,
            ReverbPreset::StudioMedium => 0x4840,
            ReverbPreset::StudioLarge => 0x6FE0,
            ReverbPreset::Hall => 0xADE0,
            ReverbPreset::HalfEcho => 0x3C00,
            ReverbPreset::SpaceEcho => 0xF6C0,
            ReverbPreset::ChaosEcho => 0x18040,
            ReverbPreset::Delay => 0x18040,
        }
    }

    /// `ESA` register value for this preset: `(0x80000 - size) / 8`.
    pub const fn esa(self) -> u16 {
        ((0x80000 - self.size_bytes()) / 8) as u16
    }

    /// The 32 reverb configuration words in register order
    /// (`0x1F80_1DC0 + 2*i`, `i = 0..32`).
    pub const fn registers(self) -> [u16; REVERB_COUNT] {
        match self {
            ReverbPreset::Off => [
                0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
                0x0000, 0x0000, 0x0001, 0x0001, 0x0001, 0x0001, 0x0001, 0x0001,
                0x0000, 0x0000, 0x0001, 0x0001, 0x0001, 0x0001, 0x0001, 0x0001,
                0x0000, 0x0000, 0x0001, 0x0001, 0x0001, 0x0001, 0x0000, 0x0000,
            ],
            ReverbPreset::Room => [
                0x007D, 0x005B, 0x6D80, 0x54B8, 0xBED0, 0x0000, 0x0000, 0xBA80,
                0x5800, 0x5300, 0x04D6, 0x0333, 0x03F0, 0x0227, 0x0374, 0x01EF,
                0x0334, 0x01B5, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
                0x0000, 0x0000, 0x01B4, 0x0136, 0x00B8, 0x005C, 0x8000, 0x8000,
            ],
            ReverbPreset::StudioSmall => [
                0x0033, 0x0025, 0x70F0, 0x4FA8, 0xBCE0, 0x4410, 0xC0F0, 0x9C00,
                0x5280, 0x4EC0, 0x03E4, 0x031B, 0x03A4, 0x02AF, 0x0372, 0x0266,
                0x031C, 0x025D, 0x025C, 0x018E, 0x022F, 0x0135, 0x01D2, 0x00B7,
                0x018F, 0x00B5, 0x00B4, 0x0080, 0x004C, 0x0026, 0x8000, 0x8000,
            ],
            ReverbPreset::StudioMedium => [
                0x00B1, 0x007F, 0x70F0, 0x4FA8, 0xBCE0, 0x4510, 0xBEF0, 0xB4C0,
                0x5280, 0x4EC0, 0x0904, 0x076B, 0x0824, 0x065F, 0x07A2, 0x0616,
                0x076C, 0x05ED, 0x05EC, 0x042E, 0x050F, 0x0305, 0x0462, 0x02B7,
                0x042F, 0x0265, 0x0264, 0x01B2, 0x0100, 0x0080, 0x8000, 0x8000,
            ],
            ReverbPreset::StudioLarge => [
                0x00E3, 0x00A9, 0x6F60, 0x4FA8, 0xBCE0, 0x4510, 0xBEF0, 0xA680,
                0x5680, 0x52C0, 0x0DFB, 0x0B58, 0x0D09, 0x0A3C, 0x0BD9, 0x0973,
                0x0B59, 0x08DA, 0x08D9, 0x05E9, 0x07EC, 0x04B0, 0x06EF, 0x03D2,
                0x05EA, 0x031D, 0x031C, 0x0238, 0x0154, 0x00AA, 0x8000, 0x8000,
            ],
            ReverbPreset::Hall => [
                0x01A5, 0x0139, 0x6000, 0x5000, 0x4C00, 0xB800, 0xBC00, 0xC000,
                0x6000, 0x5C00, 0x15BA, 0x11BB, 0x14C2, 0x10BD, 0x11BC, 0x0DC1,
                0x11C0, 0x0DC3, 0x0DC0, 0x09C1, 0x0BC4, 0x07C1, 0x0A00, 0x06CD,
                0x09C2, 0x05C1, 0x05C0, 0x041A, 0x0274, 0x013A, 0x8000, 0x8000,
            ],
            ReverbPreset::HalfEcho => [
                0x0017, 0x0013, 0x70F0, 0x4FA8, 0xBCE0, 0x4510, 0xBEF0, 0x8500,
                0x5F80, 0x54C0, 0x0371, 0x02AF, 0x02E5, 0x01DF, 0x02B0, 0x01D7,
                0x0358, 0x026A, 0x01D6, 0x011E, 0x012D, 0x00B1, 0x011F, 0x0059,
                0x01A0, 0x00E3, 0x0058, 0x0040, 0x0028, 0x0014, 0x8000, 0x8000,
            ],
            ReverbPreset::SpaceEcho => [
                0x033D, 0x0231, 0x7E00, 0x5000, 0xB400, 0xB000, 0x4C00, 0xB000,
                0x6000, 0x5400, 0x1ED6, 0x1A31, 0x1D14, 0x183B, 0x1BC2, 0x16B2,
                0x1A32, 0x15EF, 0x15EE, 0x1055, 0x1334, 0x0F2D, 0x11F6, 0x0C5D,
                0x1056, 0x0AE1, 0x0AE0, 0x07A2, 0x0464, 0x0232, 0x8000, 0x8000,
            ],
            ReverbPreset::ChaosEcho => [
                0x0001, 0x0001, 0x7FFF, 0x7FFF, 0x0000, 0x0000, 0x0000, 0x8100,
                0x0000, 0x0000, 0x1FFF, 0x0FFF, 0x1005, 0x0005, 0x0000, 0x0000,
                0x1005, 0x0005, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
                0x0000, 0x0000, 0x1004, 0x1002, 0x0004, 0x0002, 0x8000, 0x8000,
            ],
            ReverbPreset::Delay => [
                0x0001, 0x0001, 0x7FFF, 0x7FFF, 0x0000, 0x0000, 0x0000, 0x0000,
                0x0000, 0x0000, 0x1FFF, 0x0FFF, 0x1005, 0x0005, 0x0000, 0x0000,
                0x1005, 0x0005, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000, 0x0000,
                0x0000, 0x0000, 0x1004, 0x1002, 0x0004, 0x0002, 0x8000, 0x8000,
            ],
        }
    }
}

/// Snapshot of the 32 reverb configuration registers used during one
/// 22050 Hz reverb cycle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReverbRegisters {
    /// `1F801DC0` APF offset 1 (8-byte units).
    pub d_apf1: u16,
    /// `1F801DC2` APF offset 2.
    pub d_apf2: u16,
    /// `1F801DC4` reflection volume 1 (IIR coefficient).
    pub v_iir: u16,
    /// `1F801DC6` comb volume 1.
    pub v_comb1: u16,
    /// `1F801DC8` comb volume 2.
    pub v_comb2: u16,
    /// `1F801DCA` comb volume 3.
    pub v_comb3: u16,
    /// `1F801DCC` comb volume 4.
    pub v_comb4: u16,
    /// `1F801DCE` wall reflection volume.
    pub v_wall: u16,
    /// `1F801DD0` all-pass volume 1.
    pub v_apf1: u16,
    /// `1F801DD2` all-pass volume 2.
    pub v_apf2: u16,
    /// `1F801DD4` left same-side reflection address.
    pub m_lsame: u16,
    /// `1F801DD6` right same-side reflection address.
    pub m_rsame: u16,
    /// `1F801DD8` left comb 1 address.
    pub m_lcomb1: u16,
    /// `1F801DDA` right comb 1 address.
    pub m_rcomb1: u16,
    /// `1F801DDC` left comb 2 address.
    pub m_lcomb2: u16,
    /// `1F801DDE` right comb 2 address.
    pub m_rcomb2: u16,
    /// `1F801DE0` left same-side delay.
    pub d_lsame: u16,
    /// `1F801DE2` right same-side delay.
    pub d_rsame: u16,
    /// `1F801DE4` left different-side reflection address.
    pub m_ldiff: u16,
    /// `1F801DE6` right different-side reflection address.
    pub m_rdiff: u16,
    /// `1F801DE8` left comb 3 address.
    pub m_lcomb3: u16,
    /// `1F801DEA` right comb 3 address.
    pub m_rcomb3: u16,
    /// `1F801DEC` left comb 4 address.
    pub m_lcomb4: u16,
    /// `1F801DEE` right comb 4 address.
    pub m_rcomb4: u16,
    /// `1F801DF0` left different-side delay.
    pub d_ldiff: u16,
    /// `1F801DF2` right different-side delay.
    pub d_rdiff: u16,
    /// `1F801DF4` left APF1 address.
    pub m_lapf1: u16,
    /// `1F801DF6` right APF1 address.
    pub m_rapf1: u16,
    /// `1F801DF8` left APF2 address.
    pub m_lapf2: u16,
    /// `1F801DFA` right APF2 address.
    pub m_rapf2: u16,
    /// `1F801DFC` reverb input volume left.
    pub v_lin: u16,
    /// `1F801DFE` reverb input volume right.
    pub v_rin: u16,
}

impl ReverbRegisters {
    /// Builds a snapshot from the SPU register file.
    pub fn from_register_file(regs: &[u16; REGISTER_COUNT]) -> Self {
        let base = register_index(REVERB_BASE).expect("reverb window inside register file");
        let r = &regs[base..base + REVERB_COUNT];
        Self {
            d_apf1: r[0],
            d_apf2: r[1],
            v_iir: r[2],
            v_comb1: r[3],
            v_comb2: r[4],
            v_comb3: r[5],
            v_comb4: r[6],
            v_wall: r[7],
            v_apf1: r[8],
            v_apf2: r[9],
            m_lsame: r[10],
            m_rsame: r[11],
            m_lcomb1: r[12],
            m_rcomb1: r[13],
            m_lcomb2: r[14],
            m_rcomb2: r[15],
            d_lsame: r[16],
            d_rsame: r[17],
            m_ldiff: r[18],
            m_rdiff: r[19],
            m_lcomb3: r[20],
            m_rcomb3: r[21],
            m_lcomb4: r[22],
            m_rcomb4: r[23],
            d_ldiff: r[24],
            d_rdiff: r[25],
            m_lapf1: r[26],
            m_rapf1: r[27],
            m_lapf2: r[28],
            m_rapf2: r[29],
            v_lin: r[30],
            v_rin: r[31],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_work_areas_and_esa_follow_documented_formula() {
        for preset in ReverbPreset::ALL {
            assert_eq!(preset.esa() as u32, (0x80000 - preset.size_bytes()) / 8);
            assert!(preset.size_bytes() >= 0x10);
        }
        assert_eq!(ReverbPreset::Room.esa(), 0xFB28);
        assert_eq!(ReverbPreset::Off.esa(), 0xFFFE);
        assert_eq!(ReverbPreset::Hall.esa(), ((0x80000u32 - 0xADE0) / 8) as u16);
    }

    #[test]
    fn room_and_hall_register_snapshots_match_documented_values() {
        let room = ReverbRegisters::from_register_file(&{
            let mut regs = [0u16; REGISTER_COUNT];
            let base = register_index(REVERB_BASE).unwrap();
            regs[base..base + REVERB_COUNT].copy_from_slice(&ReverbPreset::Room.registers());
            regs
        });
        assert_eq!(room.d_apf1, 0x007D);
        assert_eq!(room.v_iir, 0x6D80);
        assert_eq!(room.v_lin, 0x8000);
        assert_eq!(room.v_rin, 0x8000);

        let hall = ReverbRegisters::from_register_file(&{
            let mut regs = [0u16; REGISTER_COUNT];
            let base = register_index(REVERB_BASE).unwrap();
            regs[base..base + REVERB_COUNT].copy_from_slice(&ReverbPreset::Hall.registers());
            regs
        });
        assert_eq!((hall.d_apf1, hall.d_apf2, hall.v_iir), (0x01A5, 0x0139, 0x6000));
        assert_eq!(hall.m_lapf2, 0x0274);
    }
}
