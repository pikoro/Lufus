//! Port of Rufus 4.16's `hdd_vs_ufd.h` tables and `smart.c:IsHDD()` heuristic scorer.
//! Positive score => HDD/SSD; zero or negative => USB Flash Drive (UFD).

const GB: u64 = 1_073_741_824;

/// Model prefix identifiers (`#` matches any ASCII digit `0..=9`).
const STR_SCORE: &[(&str, i8)] = &[
    ("IC#", 10),
    ("ST#", 10),
    ("MX#", 10),
    ("WDC", 10),
    ("IBM", 10),
    ("STM#", 10),
    ("HDS#", 10),
    ("HDP#", 10),
    ("HDT#", 10),
    ("HTE#", 10),
    ("HTS#", 10),
    ("HUA#", 10),
    ("APPLE", 10),
    ("INTEL", 10),
    ("MAXTOR", 10),
    ("HITACHI", 10),
    ("SEAGATE", 10),
    ("SAMSUNG", 5),
    ("FUJITSU", 10),
    ("TOSHIBA", 5),
    ("QUANTUM", 10),
    ("EXCELSTOR", 10),
    ("CORSAIR", -15),
    ("KINGMAX", -15),
    ("KINGSTON", -15),
    ("LEXAR", -15),
    ("MUSHKIN", -15),
    ("PNY", -15),
    ("SANDISK", -15),
    ("TRANSCEND", -15),
];

/// Case-insensitive substring adjustments.
const STR_ADJUST: &[(&str, i8)] = &[
    ("SSK Port able", -20),
    ("Gadget", -10),
    ("Flash", -10),
    ("SD-CARD", -10),
    ("uSD Card", -10),
    ("HDD", 20),
    ("SATA", 20),
    ("SCSI", 20),
    ("SSD", 20),
];

/// Known USB Vendor IDs.
const VID_SCORE: &[(u16, i8)] = &[
    (0x0011, -5),
    (0x03f0, -5),
    (0x0409, -10),
    (0x0411, 5),
    (0x0420, -5),
    (0x046d, -5),
    (0x0480, 5),
    (0x048d, -10),
    (0x04b4, 10),
    (0x04c5, 7),
    (0x04e8, 5),
    (0x04f3, -5),
    (0x04fc, 5),
    (0x056e, -5),
    (0x058f, -5),
    (0x059b, 7),
    (0x059f, 5),
    (0x05ab, 10),
    (0x05dc, -5),
    (0x05e3, -5),
    (0x067b, 7),
    (0x0718, -2),
    (0x0781, -5),
    (0x07ab, 8),
    (0x090c, -5),
    (0x0928, 10),
    (0x0930, -8),
    (0x093a, -5),
    (0x0951, -5),
    (0x09da, -5),
    (0x0b27, -5),
    (0x0bc2, 10),
    (0x0bda, -10),
    (0x0c76, -5),
    (0x0cf2, -5),
    (0x0d49, 10),
    (0x0dc4, 10),
    (0x1000, -5),
    (0x1002, -5),
    (0x1005, -5),
    (0x1043, -5),
    (0x1058, 10),
    (0x1221, -5),
    (0x125f, -5),
    (0x12d1, -5),
    (0x1307, -5),
    (0x13fd, 10),
    (0x13fe, -5),
    (0x14cd, -5),
    (0x1516, -5),
    (0x152d, 10),
    (0x1687, -5),
    (0x174c, 3),
    (0x1759, 8),
    (0x18a5, -2),
    (0x18ec, -5),
    (0x1908, -5),
    (0x1a4a, 10),
    (0x1b1c, -5),
    (0x1e3d, -5),
    (0x1f75, -2),
    (0x2001, -5),
    (0x201e, -5),
    (0x2109, 10),
    (0x2188, -5),
    (0x3538, -5),
    (0x413c, -5),
    (0x4971, 10),
    (0x5136, -5),
    (0x8564, -5),
    (0x8644, -5),
    (0xeeee, -5),
];

/// Known USB VID:PID overrides.
const VIDPID_SCORE: &[(u16, u16, i8)] = &[
    (0x03f0, 0xbd07, 10),
    (0x0402, 0x5621, 10),
    (0x040d, 0x6204, 10),
    (0x043e, 0x70f1, 10),
    (0x0471, 0x2021, 10),
    (0x05e3, 0x0718, 10),
    (0x05e3, 0x0719, 10),
    (0x05e3, 0x0731, 10),
    (0x0634, 0x0655, 5),
    (0x0718, 0x1000, 7),
    (0x0939, 0x0b16, 10),
    (0x0c0b, 0xb001, 10),
    (0x0c0b, 0xb159, 10),
    (0x0e21, 0x0510, 5),
    (0x1058, 0x0702, 5),
    (0x11b0, 0x6298, 10),
    (0x125f, 0xa93a, 10),
    (0x125f, 0xa94a, 10),
    (0x14cd, 0x6116, 10),
    (0x18a5, 0x0214, 10),
    (0x18a5, 0x0215, 10),
    (0x18a5, 0x0216, 10),
    (0x18a5, 0x0227, 10),
    (0x18a5, 0x022a, 10),
    (0x18a5, 0x022b, 10),
    (0x18a5, 0x0237, 10),
    (0x1bcf, 0x0c31, 10),
    (0x1f75, 0x0888, 10),
    (0x3538, 0x0902, 10),
    (0x55aa, 0x0015, 10),
    (0x55aa, 0x0102, 8),
    (0x55aa, 0x0103, 10),
    (0x55aa, 0x1234, 8),
    (0x55aa, 0x2b00, 8),
    (0x6795, 0x2756, 2),
    // UFD exceptions
    (0x0324, 0xbc06, -20),
    (0x0324, 0xbc08, -20),
    (0x0325, 0xac02, -20),
    (0x0411, 0x01e8, -20),
    (0x04e8, 0x0100, -20),
    (0x04e8, 0x0101, -20),
    (0x04e8, 0x1a23, -20),
    (0x04e8, 0x5120, -20),
    (0x04e8, 0x6300, -20),
    (0x04e8, 0x6818, -20),
    (0x04e8, 0x6845, -20),
    (0x04e8, 0x685e, -20),
    (0x04fc, 0x05d8, -20),
    (0x04fc, 0x5720, -20),
    (0x059f, 0x1027, -20),
    (0x059f, 0x103b, -20),
    (0x059f, 0x1064, -20),
    (0x059f, 0x1079, -20),
    (0x05ac, 0x8400, -20),
    (0x05ac, 0x8401, -20),
    (0x05ac, 0x8402, -20),
    (0x05ac, 0x8403, -20),
    (0x05ac, 0x8404, -20),
    (0x05ac, 0x8405, -20),
    (0x05ac, 0x8406, -20),
    (0x05ac, 0x8407, -20),
    (0x067b, 0x2506, -20),
    (0x067b, 0x2517, -20),
    (0x067b, 0x2528, -20),
    (0x067b, 0x2731, -20),
    (0x067b, 0x2733, -20),
    (0x067b, 0x3400, -10),
    (0x067b, 0x3500, -10),
    (0x0781, 0x5580, -20),
    (0x07ab, 0xfcab, -20),
    (0x090c, 0x1000, -20),
    (0x0930, 0x1400, -20),
    (0x0930, 0x6533, -20),
    (0x0930, 0x653e, -20),
    (0x0930, 0x6544, -20),
    (0x0930, 0x6545, -20),
    (0x0bc2, 0x3312, -20),
    (0x152d, 0x0901, -20),
    (0x18a5, 0x0243, -20),
    (0x18a5, 0x0245, -20),
    (0x18a5, 0x0302, -20),
    (0x18a5, 0x0304, -20),
    (0x18a5, 0x3327, -20),
    (0x1f75, 0x0917, -10),
    (0x23a9, 0xef18, -10),
    (0x6557, 0x0021, -5),
];

/// Compute Rufus's HDD-vs-UFD heuristic score.
/// Returns `(total_score, breakdown)`. A score `> 0` indicates an HDD/SSD.
pub fn score_hdd(
    is_fixed: bool,
    size_bytes: u64,
    vid: Option<u16>,
    pid: Option<u16>,
    model: &str,
) -> (i32, Vec<i8>) {
    let mut score: i32 = 0;
    let mut breakdown = Vec::with_capacity(8);

    if is_fixed {
        breakdown.push(3);
        score += 3;
    }

    if size_bytes > 800 * GB {
        breakdown.push(15);
        score += 15;
        if size_bytes > 1800 * GB {
            breakdown.push(15);
            score += 15;
        }
    } else if size_bytes < 128 * GB {
        breakdown.push(-15);
        score -= 15;
    }

    let model_upper = model.to_ascii_uppercase();
    for &(pattern, pts) in STR_SCORE {
        if let Some(prefix) = pattern.strip_suffix('#') {
            if model_upper.starts_with(prefix)
                && model_upper
                    .as_bytes()
                    .get(prefix.len())
                    .is_some_and(|b| b.is_ascii_digit())
            {
                breakdown.push(pts);
                score += i32::from(pts);
                break;
            }
        } else if model_upper.starts_with(pattern) {
            breakdown.push(pts);
            score += i32::from(pts);
            break;
        }
    }

    for &(needle, pts) in STR_ADJUST {
        if model_upper.contains(&needle.to_ascii_uppercase()) {
            breakdown.push(pts);
            score += i32::from(pts);
        }
    }

    if let Some(v) = vid {
        if let Some(&(_, pts)) = VID_SCORE.iter().find(|&&(id, _)| id == v) {
            breakdown.push(pts);
            score += i32::from(pts);
        }
        if let Some(p) = pid {
            if let Some(&(_, _, pts)) = VIDPID_SCORE
                .iter()
                .find(|&&(id, prod, _)| id == v && prod == p)
            {
                breakdown.push(pts);
                score += i32::from(pts);
            }
        }
    }

    (score, breakdown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandisk_flash_scores_as_ufd() {
        let (score, _) = score_hdd(false, 32 * GB, Some(0x0781), Some(0x5580), "SanDisk Ultra");
        assert!(score <= 0, "expected UFD (<=0), got {score}");
    }

    #[test]
    fn seagate_2tb_usb_scores_as_hdd() {
        let (score, _) = score_hdd(true, 2000 * GB, Some(0x0bc2), Some(0xab24), "ST2000LM007");
        assert!(score > 0, "expected HDD (>0), got {score}");
    }
}
