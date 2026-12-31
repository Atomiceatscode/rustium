//! Writes x86-64 machine code (Intel's manual, volume 2).

/// A general register, by its number.
pub type R = u8;
pub const RAX: R = 0;
pub const RCX: R = 1;
pub const RDX: R = 2;
pub const RBX: R = 3;
pub const RSP: R = 4;
pub const RBP: R = 5;
pub const RSI: R = 6;
pub const RDI: R = 7;
pub const R8: R = 8;
pub const R9: R = 9;
pub const R10: R = 10;
pub const R11: R = 11;
pub const R12: R = 12;
pub const R13: R = 13;
pub const R14: R = 14;
pub const R15: R = 15;

/// An SSE register.
pub type X = u8;

/// A condition of a jump, as it is in the opcode.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Cc {
    O = 0,
    B = 2,
    AE = 3,
    E = 4,
    NE = 5,
    BE = 6,
    A = 7,
    S = 8,
    P = 10,
    NP = 11,
    L = 12,
    GE = 13,
    LE = 14,
    G = 15,
}

/// Memory at a register plus a distance.
#[derive(Clone, Copy, Debug)]
pub struct M(pub R, pub i32);

/// A place in the code that is known later.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Label(u32);

#[derive(Default)]
pub struct Asm {
    pub code: Vec<u8>,
    /// Where labels are, or `usize::MAX`.
    labels: Vec<usize>,
    /// Jumps whose distance, of four bytes, has to be filled in.
    uses: Vec<(usize, Label)>,
    /// Distances between places.
    gaps: Vec<(usize, Label, Label)>,
}

impl Asm {
    pub fn label(&mut self) -> Label {
        self.labels.push(usize::MAX);
        Label(self.labels.len() as u32 - 1)
    }
    pub fn bind(&mut self, l: Label) {
        self.labels[l.0 as usize] = self.code.len();
    }
    pub fn place(&self, l: Label) -> usize {
        self.labels[l.0 as usize]
    }
    /// Fills in the distances of jumps.
    pub fn finish(&mut self) {
        for (at, l) in std::mem::take(&mut self.uses) {
            let to = self.place(l);
            assert!(to != usize::MAX, "a jump leads nowhere");
            let by = (to as i64 - at as i64 - 4) as i32;
            self.code[at..at + 4].copy_from_slice(&by.to_le_bytes());
        }
        for (at, to, from) in std::mem::take(&mut self.gaps) {
            let by = (self.place(to) as i64 - self.place(from) as i64) as i32;
            self.code[at..at + 4].copy_from_slice(&by.to_le_bytes());
        }
    }

    fn byte(&mut self, b: u8) {
        self.code.push(b);
    }
    fn int(&mut self, v: i32) {
        self.code.extend(v.to_le_bytes());
    }

    /// An instruction with a register and a register or memory operand.
    /// `prefix` is 0 if there is none; `wide` is for operands of 64 bits.
    fn rr(&mut self, prefix: u8, wide: bool, op: &[u8], reg: u8, rm: u8) {
        self.start(prefix, wide, op, reg, rm);
        self.byte(0xc0 | (reg & 7) << 3 | rm & 7);
    }
    fn rm(&mut self, prefix: u8, wide: bool, op: &[u8], reg: u8, M(base, by): M) {
        self.start(prefix, wide, op, reg, base);
        // Without a distance, the number of `rbp` means something else.
        let (mode, short) = match by {
            0 if base & 7 != RBP => (0, true),
            -128..=127 => (0x40, true),
            _ => (0x80, false),
        };
        self.byte(mode | (reg & 7) << 3 | base & 7);
        if base & 7 == RSP {
            self.byte(0x24);
        }
        if mode != 0 {
            if short {
                self.byte(by as u8);
            } else {
                self.int(by);
            }
        }
    }
    fn start(&mut self, prefix: u8, wide: bool, op: &[u8], reg: u8, rm: u8) {
        if prefix != 0 {
            self.byte(prefix);
        }
        let rex = 0x40 | (wide as u8) << 3 | (reg >> 3) << 2 | rm >> 3;
        if rex != 0x40 {
            self.byte(rex);
        }
        self.code.extend_from_slice(op);
    }

    // ---- by opcode -----------------------------------------------------

    /// Any instruction with two registers. The first one can also be a part of
    /// the opcode.
    pub fn any(&mut self, prefix: u8, wide: bool, op: &[u8], reg: u8, rm: u8) {
        self.rr(prefix, wide, op, reg, rm);
    }
    /// The same for the lowest byte of the second register.
    pub fn any_low(&mut self, wide: bool, op: &[u8], reg: u8, rm: u8) {
        // Without a prefix some numbers mean other registers.
        self.byte(0x40 | (wide as u8) << 3 | (reg >> 3) << 2 | rm >> 3);
        self.code.extend_from_slice(op);
        self.byte(0xc0 | (reg & 7) << 3 | rm & 7);
    }
    pub fn any_mem(&mut self, prefix: u8, wide: bool, op: &[u8], reg: u8, m: M) {
        self.rm(prefix, wide, op, reg, m);
    }
    /// With memory at the sum of two registers and a distance.
    #[allow(clippy::too_many_arguments)]
    pub fn any_at(&mut self, prefix: u8, wide: bool, op: &[u8], reg: u8, base: R, index: R, by: i32) {
        if prefix != 0 {
            self.byte(prefix);
        }
        // Always there, for the lowest bytes of registers.
        self.byte(0x40 | (wide as u8) << 3 | (reg >> 3) << 2 | (index >> 3) << 1 | base >> 3);
        self.code.extend_from_slice(op);
        let short = i8::try_from(by);
        self.byte(if short.is_ok() { 0x44 } else { 0x84 } | (reg & 7) << 3);
        self.byte((index & 7) << 3 | base & 7);
        match short {
            Ok(b) => self.byte(b as u8),
            Err(_) => self.int(by),
        }
    }
    /// Fills `rdx` with the sign of `rax`, before a division.
    pub fn any_sign(&mut self, wide: bool) {
        if wide {
            self.byte(0x48);
        }
        self.byte(0x99);
    }
    /// All 16 bytes of a register.
    pub fn load_wide(&mut self, d: X, m: M) {
        self.rm(0, false, &[0x0f, 0x10], d, m);
    }
    pub fn store_wide(&mut self, m: M, s: X) {
        self.rm(0, false, &[0x0f, 0x11], s, m);
    }
    /// The last byte of an instruction.
    pub fn tail(&mut self, b: u8) {
        self.byte(b);
    }
    /// The distance between two places, as a number of 32 bits.
    pub fn distance(&mut self, to: Label, from: Label) {
        self.gaps.push((self.code.len(), to, from));
        self.int(0);
    }

    // ---- general registers ---------------------------------------------

    pub fn mov(&mut self, d: R, s: R) {
        if d != s {
            self.rr(0, true, &[0x8b], d, s);
        }
    }
    /// The lower half, which clears the upper one.
    pub fn mov32(&mut self, d: R, s: R) {
        self.rr(0, false, &[0x8b], d, s);
    }
    pub fn load(&mut self, d: R, m: M) {
        self.rm(0, true, &[0x8b], d, m);
    }
    pub fn load32(&mut self, d: R, m: M) {
        self.rm(0, false, &[0x8b], d, m);
    }
    pub fn load16(&mut self, d: R, m: M) {
        self.rm(0, false, &[0x0f, 0xb7], d, m);
    }
    pub fn store16(&mut self, m: M, s: R) {
        self.rm(0x66, false, &[0x89], s, m);
    }
    pub fn load8(&mut self, d: R, m: M) {
        self.rm(0, false, &[0x0f, 0xb6], d, m);
    }
    pub fn store(&mut self, m: M, s: R) {
        self.rm(0, true, &[0x89], s, m);
    }
    pub fn store32(&mut self, m: M, s: R) {
        self.rm(0, false, &[0x89], s, m);
    }
    /// The lower half with its sign.
    pub fn signed32(&mut self, d: R, s: R) {
        self.rr(0, true, &[0x63], d, s);
    }
    pub fn load_signed8(&mut self, d: R, m: M) {
        self.rm(0, false, &[0x0f, 0xbe], d, m);
    }
    pub fn load_signed16(&mut self, d: R, m: M) {
        self.rm(0, false, &[0x0f, 0xbf], d, m);
    }
    /// Stores the lowest byte, of a register from `r8` on.
    pub fn store_low8(&mut self, m: M, s: R) {
        self.rm(0, false, &[0x88], s, m);
    }
    /// Multiplies all 64 bits.
    pub fn mul(&mut self, d: R, s: R) {
        self.rr(0, true, &[0x0f, 0xaf], d, s);
    }
    /// Stores 64 bits.
    pub fn store_int(&mut self, m: M, v: i32) {
        self.rm(0, true, &[0xc7], 0, m);
        self.int(v);
    }
    pub fn store8(&mut self, m: M, v: u8) {
        self.rm(0, false, &[0xc6], 0, m);
        self.byte(v);
    }
    /// Compares a byte with zero.
    pub fn is_zero8(&mut self, m: M) {
        self.rm(0, false, &[0x80], 7, m);
        self.byte(0);
    }
    pub fn int32(&mut self, d: R, v: u32) {
        if v == 0 {
            return self.rr(0, false, &[0x33], d, d);
        }
        if d >= 8 {
            self.byte(0x41);
        }
        self.byte(0xb8 | d & 7);
        self.int(v as i32);
    }
    pub fn int64(&mut self, d: R, v: u64) {
        if let Ok(v) = u32::try_from(v) {
            return self.int32(d, v);
        }
        self.byte(0x48 | d >> 3);
        self.byte(0xb8 | d & 7);
        self.code.extend(v.to_le_bytes());
    }
    pub fn lea(&mut self, d: R, m: M) {
        self.rm(0, true, &[0x8d], d, m);
    }
    /// One of `add`, `or`, `and`, `sub`, `xor` and `cmp` (0, 1, 4, 5, 6, 7).
    pub fn alu(&mut self, op: u8, wide: bool, d: R, s: R) {
        self.rr(0, wide, &[op << 3 | 3], d, s);
    }
    pub fn alu_mem(&mut self, op: u8, wide: bool, d: R, m: M) {
        self.rm(0, wide, &[op << 3 | 3], d, m);
    }
    pub fn alu_int(&mut self, op: u8, wide: bool, d: R, v: i32) {
        if let Ok(b) = i8::try_from(v) {
            self.rr(0, wide, &[0x83], op, d);
            self.byte(b as u8);
        } else {
            self.rr(0, wide, &[0x81], op, d);
            self.int(v);
        }
    }
    pub fn alu_mem_int(&mut self, op: u8, wide: bool, m: M, v: i32) {
        if let Ok(b) = i8::try_from(v) {
            self.rm(0, wide, &[0x83], op, m);
            self.byte(b as u8);
        } else {
            self.rm(0, wide, &[0x81], op, m);
            self.int(v);
        }
    }
    /// `shl`, `shr` or `sar` (4, 5, 7) of 32 bits by `cl`.
    pub fn shift(&mut self, op: u8, d: R) {
        self.rr(0, false, &[0xd3], op, d);
    }
    pub fn shift_int(&mut self, op: u8, wide: bool, d: R, by: u8) {
        self.rr(0, wide, &[0xc1], op, d);
        self.byte(by);
    }
    pub fn mul_int(&mut self, d: R, s: R, v: i32) {
        self.rr(0, true, &[0x69], d, s);
        self.int(v);
    }
    pub fn test(&mut self, wide: bool, a: R, b: R) {
        self.rr(0, wide, &[0x85], a, b);
    }
    /// Divides `edx:eax`, without signs.
    pub fn div32(&mut self, by: R) {
        self.rr(0, false, &[0xf7], 6, by);
    }
    /// The condition as 0 or 1, in all of the register.
    pub fn set(&mut self, cc: Cc, d: R) {
        // Without a prefix some numbers mean other registers.
        self.byte(0x40 | d >> 3);
        self.code.extend([0x0f, 0x90 | cc as u8, 0xc0 | d & 7]);
        self.byte(0x40 | (d >> 3) << 2 | d >> 3);
        self.code.extend([0x0f, 0xb6, 0xc0 | (d & 7) << 3 | d & 7]);
    }
    pub fn push(&mut self, r: R) {
        if r >= 8 {
            self.byte(0x41);
        }
        self.byte(0x50 | r & 7);
    }
    pub fn pop(&mut self, r: R) {
        if r >= 8 {
            self.byte(0x41);
        }
        self.byte(0x58 | r & 7);
    }

    /// The address of a place in the code.
    pub fn address(&mut self, d: R, l: Label) {
        self.code.extend([0x48 | (d >> 3) << 2, 0x8d, (d & 7) << 3 | 5]);
        self.uses.push((self.code.len(), l));
        self.int(0);
    }

    // ---- jumps ---------------------------------------------------------

    pub fn jmp(&mut self, to: Label) {
        self.byte(0xe9);
        self.uses.push((self.code.len(), to));
        self.int(0);
    }
    pub fn jcc(&mut self, cc: Cc, to: Label) {
        self.code.extend([0x0f, 0x80 | cc as u8]);
        self.uses.push((self.code.len(), to));
        self.int(0);
    }
    pub fn call(&mut self, to: Label) {
        self.byte(0xe8);
        self.uses.push((self.code.len(), to));
        self.int(0);
    }
    pub fn jmp_reg(&mut self, r: R) {
        self.rr(0, false, &[0xff], 4, r);
    }
    pub fn call_reg(&mut self, r: R) {
        self.rr(0, false, &[0xff], 2, r);
    }
    pub fn ret(&mut self) {
        self.byte(0xc3);
    }

    // ---- floating point ------------------------------------------------

    pub fn movaps(&mut self, d: X, s: X) {
        if d != s {
            self.rr(0, false, &[0x0f, 0x28], d, s);
        }
    }
    pub fn load_f64(&mut self, d: X, m: M) {
        self.rm(0xf2, false, &[0x0f, 0x10], d, m);
    }
    pub fn store_f64(&mut self, m: M, s: X) {
        self.rm(0xf2, false, &[0x0f, 0x11], s, m);
    }
    /// Loads a number of 32 bits.
    pub fn load_f32(&mut self, d: X, m: M) {
        self.xorps(d, d);
        self.rm(0xf3, false, &[0x0f, 0x5a], d, m);
    }
    pub fn store_f32(&mut self, m: M, s: X) {
        self.rr(0xf2, false, &[0x0f, 0x5a], s, s);
        self.rm(0xf3, false, &[0x0f, 0x11], s, m);
    }
    /// `add`, `mul`, `sub`, `div` or `sqrt` (0x58, 0x59, 0x5c, 0x5e, 0x51).
    pub fn sse(&mut self, op: u8, d: X, s: X) {
        self.rr(0xf2, false, &[0x0f, op], d, s);
    }
    /// Rounds down, up or to zero (1 to 3), without an exception.
    pub fn round(&mut self, d: X, s: X, how: u8) {
        self.rr(0x66, false, &[0x0f, 0x3a, 0x0b], d, s);
        self.byte(8 | how);
    }
    pub fn xorps(&mut self, d: X, s: X) {
        self.rr(0, false, &[0x0f, 0x57], d, s);
    }
    /// Compares. With a NaN the parity flag is set, along with those for equal
    /// and below.
    pub fn ucomisd(&mut self, a: X, b: X) {
        self.rr(0x66, false, &[0x0f, 0x2e], a, b);
    }
    /// Cuts off the fraction. What does not fit gives the least integer.
    pub fn to_int(&mut self, d: R, s: X) {
        self.rr(0xf2, true, &[0x0f, 0x2c], d, s);
    }
    pub fn to_int32(&mut self, d: R, s: X) {
        self.rr(0xf2, false, &[0x0f, 0x2c], d, s);
    }
    pub fn from_int(&mut self, wide: bool, d: X, s: R) {
        // It leaves the upper half, and so would wait for what was there.
        self.xorps(d, d);
        self.rr(0xf2, wide, &[0x0f, 0x2a], d, s);
    }
    pub fn bits_from(&mut self, d: X, s: R) {
        self.rr(0x66, true, &[0x0f, 0x6e], d, s);
    }
    pub fn bits_to(&mut self, d: R, s: X) {
        self.rr(0x66, true, &[0x0f, 0x7e], s, d);
    }
}
