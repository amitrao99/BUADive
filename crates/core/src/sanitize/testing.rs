//! A tiny deterministic generator for fuzz-style tests.

pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub(crate) fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub(crate) fn below(&mut self, bound: usize) -> usize {
        usize::try_from(self.next() % (bound.max(1) as u64)).unwrap_or(0)
    }

    pub(crate) fn chance(&mut self, one_in: usize) -> bool {
        self.below(one_in) == 0
    }

    pub(crate) fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }

    /// Characters from anywhere, weighted towards the troublesome ranges.
    pub(crate) fn unicode(&mut self, max_len: usize) -> String {
        const BASES: [u32; 10] = [
            0, 0x20, 0x7F, 0x300, 0x400, 0x2000, 0x2060, 0xFE00, 0xFF00, 0xE0000,
        ];
        let len = self.below(max_len + 1);
        (0..len)
            .filter_map(|_| {
                let point = if self.chance(5) {
                    self.below(0x11_0000) as u32
                } else {
                    *self.pick(&BASES) + self.below(128) as u32
                };
                char::from_u32(point)
            })
            .collect()
    }

    /// A string glued together from the given pieces and a little random noise.
    pub(crate) fn soup(&mut self, pieces: &[&str], max_pieces: usize) -> String {
        let count = self.below(max_pieces + 1);
        let mut out = String::new();
        for _ in 0..count {
            if self.chance(8) {
                out.push_str(&self.unicode(4));
            } else {
                out.push_str(self.pick(pieces));
            }
        }
        out
    }
}
