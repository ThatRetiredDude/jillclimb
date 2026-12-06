//! SHA-256 of ordered test inventories. FIPS 180-4 §§4.2.2, 5 and 6.2.
#![forbid(unsafe_code)]

use std::fmt::Write;

const INITIAL: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];
const K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// Hash a sequence of test data without copying the entire inventory.
pub struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    len: u64,
}

impl Sha256 {
    pub const fn new() -> Self {
        Self {
            state: INITIAL,
            block: [0; 64],
            len: 0,
        }
    }

    /// Feed any number of bytes.
    ///
    /// # Panics
    /// Panics if the byte count exceeds `u64::MAX`.
    pub fn update(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let index = (self.len % 64) as usize;
            let n = bytes.len().min(64 - index);
            self.block[index..index + n].copy_from_slice(&bytes[..n]);
            self.len = self.len.checked_add(n as u64).expect("SHA-256 byte length");
            bytes = &bytes[n..];
            if index + n == 64 {
                self.compress();
            }
        }
    }

    /// Return lowercase hexadecimal, matching Bazel's pin syntax.
    ///
    /// # Panics
    /// Panics if the total input exceeds SHA-256's 64-bit length in bits.
    pub fn finish(mut self) -> String {
        let len = self.len.checked_mul(8).expect("SHA-256 bit length");
        self.update(&[0x80]);
        let padding = 120 - (self.len % 64) as usize;
        self.update(&[0; 64][..padding % 64]);
        self.update(&len.to_be_bytes());
        let mut out = String::with_capacity(64);
        for word in self.state {
            write!(out, "{word:08x}").expect("write to string");
        }
        out
    }

    fn compress(&mut self) {
        let mut schedule = [0_u32; 64];
        for (word, bytes) in schedule.iter_mut().zip(self.block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for i in 16..64 {
            let x = schedule[i - 15];
            let y = schedule[i - 2];
            let s0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
            let s1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
            schedule[i] = schedule[i - 16]
                .wrapping_add(s0)
                .wrapping_add(schedule[i - 7])
                .wrapping_add(s1);
        }
        let [
            mut wa,
            mut wb,
            mut wc,
            mut wd,
            mut we,
            mut wf,
            mut wg,
            mut wh,
        ] = self.state;
        for (word, k) in schedule.into_iter().zip(K) {
            let s0 = wa.rotate_right(2) ^ wa.rotate_right(13) ^ wa.rotate_right(22);
            let s1 = we.rotate_right(6) ^ we.rotate_right(11) ^ we.rotate_right(25);
            let choose = (we & wf) ^ (!we & wg);
            let majority = (wa & wb) ^ (wa & wc) ^ (wb & wc);
            let t1 = wh
                .wrapping_add(s1)
                .wrapping_add(choose)
                .wrapping_add(k)
                .wrapping_add(word);
            let t2 = s0.wrapping_add(majority);
            [wa, wb, wc, wd, we, wf, wg, wh] = [
                t1.wrapping_add(t2),
                wa,
                wb,
                wc,
                wd.wrapping_add(t1),
                we,
                wf,
                wg,
            ];
        }
        for (word, value) in self.state.iter_mut().zip([wa, wb, wc, wd, we, wf, wg, wh]) {
            *word = word.wrapping_add(value);
        }
    }
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}
