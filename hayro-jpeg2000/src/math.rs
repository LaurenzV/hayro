use alloc::vec;
use alloc::vec::Vec;

pub(crate) const MAX_SIMD_WIDTH: usize = 16;

#[cfg(feature = "jxl-simd")]
mod inner {
    use core::ops::{Add, Mul, Sub};
    use jxl_simd::{F32SimdVec, I32SimdVec, ScalarDescriptor, SimdDescriptor, SimdMask, U8SimdVec};

    pub(crate) trait Simd: SimdDescriptor {
        const LANES: usize = <Self::F32Vec as F32SimdVec>::LEN;
        const U8_LANES: usize = <Self::U8Vec as U8SimdVec>::LEN;
    }

    impl<S: SimdDescriptor> Simd for S {}

    #[derive(Copy, Clone)]
    pub(crate) enum Level {
        #[cfg(target_arch = "x86_64")]
        Avx512(jxl_simd::Avx512Descriptor),
        #[cfg(target_arch = "x86_64")]
        Avx(jxl_simd::AvxDescriptor),
        #[cfg(target_arch = "x86_64")]
        Sse42(jxl_simd::Sse42Descriptor),
        #[cfg(target_arch = "aarch64")]
        Neon(jxl_simd::NeonDescriptor),
        #[cfg(target_arch = "wasm32")]
        Simd128(jxl_simd::Simd128Descriptor),
        Scalar(ScalarDescriptor),
    }

    impl Level {
        #[inline(always)]
        pub(crate) fn new() -> Self {
            #[cfg(target_arch = "x86_64")]
            {
                if let Some(d) = jxl_simd::Avx512Descriptor::new() {
                    return Self::Avx512(d);
                }
                if let Some(d) = jxl_simd::AvxDescriptor::new() {
                    return Self::Avx(d);
                }
                if let Some(d) = jxl_simd::Sse42Descriptor::new() {
                    return Self::Sse42(d);
                }
            }

            #[cfg(target_arch = "aarch64")]
            {
                if let Some(d) = jxl_simd::NeonDescriptor::new() {
                    return Self::Neon(d);
                }
            }

            #[cfg(target_arch = "wasm32")]
            {
                if let Some(d) = jxl_simd::Simd128Descriptor::new() {
                    return Self::Simd128(d);
                }
            }

            Self::Scalar(ScalarDescriptor::new().unwrap())
        }
    }

    macro_rules! jxl_dispatch {
        ($level:expr, $simd:ident => $body:expr) => {{
            use ::jxl_simd::SimdDescriptor as _;
            match $level {
                #[cfg(target_arch = "x86_64")]
                $crate::math::Level::Avx512(d) => d.call(
                    #[inline(always)]
                    |$simd| $body,
                ),
                #[cfg(target_arch = "x86_64")]
                $crate::math::Level::Avx(d) => d.call(
                    #[inline(always)]
                    |$simd| $body,
                ),
                #[cfg(target_arch = "x86_64")]
                $crate::math::Level::Sse42(d) => d.call(
                    #[inline(always)]
                    |$simd| $body,
                ),
                #[cfg(target_arch = "aarch64")]
                $crate::math::Level::Neon(d) => d.call(
                    #[inline(always)]
                    |$simd| $body,
                ),
                #[cfg(target_arch = "wasm32")]
                $crate::math::Level::Simd128(d) => d.call(
                    #[inline(always)]
                    |$simd| $body,
                ),
                $crate::math::Level::Scalar(d) => d.call(
                    #[inline(always)]
                    |$simd| $body,
                ),
            }
        }};
    }

    pub(crate) use jxl_dispatch as dispatch;

    #[derive(Copy, Clone)]
    pub(crate) struct F32Vec<S: Simd> {
        inner: S::F32Vec,
        simd: S,
    }

    impl<S: Simd> F32Vec<S> {
        #[inline(always)]
        pub(crate) fn from_slice(simd: S, slice: &[f32]) -> Self {
            Self {
                inner: S::F32Vec::load(simd, slice),
                simd,
            }
        }

        #[inline(always)]
        pub(crate) fn splat(simd: S, value: f32) -> Self {
            Self {
                inner: S::F32Vec::splat(simd, value),
                simd,
            }
        }

        #[inline(always)]
        pub(crate) fn mul_add(self, mul: Self, addend: Self) -> Self {
            Self {
                inner: self.inner.mul_add(mul.inner, addend.inner),
                simd: self.simd,
            }
        }

        #[inline(always)]
        pub(crate) fn floor(self) -> Self {
            Self {
                inner: self.inner.floor(),
                simd: self.simd,
            }
        }

        #[inline(always)]
        pub(crate) fn store(self, slice: &mut [f32]) {
            self.inner.store(slice);
        }

        #[inline(always)]
        pub(crate) fn store_interleaved_2(self, other: Self, slice: &mut [f32]) {
            S::F32Vec::store_interleaved_2(self.inner, other.inner, slice);
        }

        // Moves all lanes up by one and fills the first with the last one of `previous`.
        #[inline(always)]
        pub(crate) fn shift_in(self, previous: Self) -> Self {
            let mut lanes = [0.0; 2 * super::MAX_SIMD_WIDTH];
            previous.inner.store(&mut lanes);
            self.inner.store(&mut lanes[S::LANES..]);
            Self::from_slice(self.simd, &lanes[S::LANES - 1..])
        }

        #[inline(always)]
        pub(crate) fn min(self, other: Self) -> Self {
            Self {
                inner: self.inner.min(other.inner),
                simd: self.simd,
            }
        }

        #[inline(always)]
        pub(crate) fn max(self, other: Self) -> Self {
            Self {
                inner: self.inner.max(other.inner),
                simd: self.simd,
            }
        }
    }

    impl<S: Simd> Add for F32Vec<S> {
        type Output = Self;
        #[inline(always)]
        fn add(self, rhs: Self) -> Self {
            Self {
                inner: self.inner + rhs.inner,
                simd: self.simd,
            }
        }
    }

    impl<S: Simd> Sub for F32Vec<S> {
        type Output = Self;
        #[inline(always)]
        fn sub(self, rhs: Self) -> Self {
            Self {
                inner: self.inner - rhs.inner,
                simd: self.simd,
            }
        }
    }

    impl<S: Simd> Mul for F32Vec<S> {
        type Output = Self;
        #[inline(always)]
        fn mul(self, rhs: Self) -> Self {
            Self {
                inner: self.inner * rhs.inner,
                simd: self.simd,
            }
        }
    }

    impl<S: Simd> Add<f32> for F32Vec<S> {
        type Output = Self;
        #[inline(always)]
        fn add(self, rhs: f32) -> Self {
            Self {
                inner: self.inner + S::F32Vec::splat(self.simd, rhs),
                simd: self.simd,
            }
        }
    }

    impl<S: Simd> Mul<f32> for F32Vec<S> {
        type Output = Self;
        #[inline(always)]
        fn mul(self, rhs: f32) -> Self {
            Self {
                inner: self.inner * S::F32Vec::splat(self.simd, rhs),
                simd: self.simd,
            }
        }
    }

    #[inline(always)]
    pub(super) fn round_and_interleave<S: Simd, const N: usize>(
        simd: S,
        channels: [&[f32]; N],
        scale: f32,
        out: &mut [u8],
    ) {
        match N {
            1 => convert_to_u8_slice(simd, channels[0], scale, out),
            2 => S::U8Vec::store_interleaved_2(
                to_u8(simd, channels[0], scale),
                to_u8(simd, channels[1], scale),
                out,
            ),
            3 => S::U8Vec::store_interleaved_3(
                to_u8(simd, channels[0], scale),
                to_u8(simd, channels[1], scale),
                to_u8(simd, channels[2], scale),
                out,
            ),
            4 => S::U8Vec::store_interleaved_4(
                to_u8(simd, channels[0], scale),
                to_u8(simd, channels[1], scale),
                to_u8(simd, channels[2], scale),
                to_u8(simd, channels[3], scale),
                out,
            ),
            _ => unreachable!(),
        }
    }

    #[inline(always)]
    pub(crate) fn reconstruct_coefficients<S: Simd>(
        simd: S,
        coefficients: &[i32],
        bit_positions: &[i32],
        irreversible: bool,
        step: f32,
        out: &mut [f32],
    ) {
        let coefficients = S::I32Vec::load(simd, coefficients);
        let bit_positions = S::I32Vec::load(simd, bit_positions);
        let zero = S::F32Vec::zero(simd);

        let magnitude = coefficients & S::I32Vec::splat(simd, i32::MAX);
        let sign = coefficients & S::I32Vec::splat(simd, i32::MIN);
        let mut offset = (bit_positions + S::I32Vec::splat(simd, 126))
            .shl::<23, 23>()
            .bitcast_to_f32();
        if !irreversible {
            offset = bit_positions.eq_zero().if_then_else_f32(zero, offset);
        }

        let value = ((magnitude.as_f32() + offset).bitcast_to_i32() | sign).bitcast_to_f32();
        magnitude
            .eq_zero()
            .if_then_else_f32(zero, value * S::F32Vec::splat(simd, step))
            .store(out);
    }

    #[inline(always)]
    fn convert_to_u8_slice<S: Simd>(simd: S, values: &[f32], scale: f32, out: &mut [u8]) {
        let scale = S::F32Vec::splat(simd, scale);
        let half = S::F32Vec::splat(simd, 0.5);
        let zero = S::F32Vec::zero(simd);
        let max = S::F32Vec::splat(simd, 255.0);
        let mut i = 0;
        while i < S::U8_LANES {
            // Separate multiply and add plus truncating conversion to match scalar `(x * scale + 0.5) as u8`.
            let v = (S::F32Vec::load(simd, &values[i..]) * scale + half)
                .max(zero)
                .min(max);
            v.as_i32().store_u8(&mut out[i..]);
            i += S::LANES;
        }
    }

    #[inline(always)]
    fn to_u8<S: Simd>(simd: S, values: &[f32], scale: f32) -> S::U8Vec {
        let mut buf = [0_u8; 64];
        convert_to_u8_slice(simd, values, scale, &mut buf);
        S::U8Vec::load(simd, &buf)
    }
}

#[cfg(all(feature = "simd", not(feature = "jxl-simd")))]
mod inner {
    use core::ops::{Add, Mul, Sub};
    use fearless_simd::{SimdBase, SimdFloat};

    pub(crate) use fearless_simd::{Level, dispatch};

    const LANES: usize = 8;

    pub(crate) trait Simd: fearless_simd::Simd {
        const LANES: usize = LANES;
        const U8_LANES: usize = 16;
    }

    impl<S: fearless_simd::Simd> Simd for S {}

    #[derive(Copy, Clone)]
    #[repr(C, align(32))]
    pub(crate) struct F32Vec<S: Simd> {
        inner: fearless_simd::f32x8<S>,
    }

    impl<S: Simd> F32Vec<S> {
        #[inline(always)]
        pub(crate) fn from_slice(simd: S, slice: &[f32]) -> Self {
            Self {
                inner: fearless_simd::f32x8::from_slice(simd, slice),
            }
        }

        #[inline(always)]
        pub(crate) fn splat(simd: S, value: f32) -> Self {
            Self {
                inner: fearless_simd::f32x8::splat(simd, value),
            }
        }

        #[inline(always)]
        pub(crate) fn mul_add(self, mul: Self, addend: Self) -> Self {
            Self {
                inner: self.inner.mul_add(mul.inner, addend.inner),
            }
        }

        #[inline(always)]
        pub(crate) fn floor(self) -> Self {
            Self {
                inner: self.inner.floor(),
            }
        }

        #[inline(always)]
        pub(crate) fn store(self, slice: &mut [f32]) {
            self.inner.store_slice(&mut slice[..LANES]);
        }

        #[inline(always)]
        pub(crate) fn store_interleaved_2(self, other: Self, slice: &mut [f32]) {
            let (low, high) = slice.split_at_mut(LANES);
            self.inner
                .zip_low(other.inner)
                .store_slice(&mut low[..LANES]);
            self.inner
                .zip_high(other.inner)
                .store_slice(&mut high[..LANES]);
        }

        // Moves all lanes up by one and fills the first with the last one of `previous`.
        #[inline(always)]
        pub(crate) fn shift_in(self, previous: Self) -> Self {
            Self {
                inner: previous.inner.slide::<{ LANES - 1 }>(self.inner),
            }
        }

        #[inline(always)]
        pub(crate) fn min(self, other: Self) -> Self {
            Self {
                inner: self.inner.min(other.inner),
            }
        }

        #[inline(always)]
        pub(crate) fn max(self, other: Self) -> Self {
            Self {
                inner: self.inner.max(other.inner),
            }
        }
    }

    impl<S: Simd> Add for F32Vec<S> {
        type Output = Self;
        #[inline(always)]
        fn add(self, rhs: Self) -> Self {
            Self {
                inner: self.inner + rhs.inner,
            }
        }
    }

    impl<S: Simd> Sub for F32Vec<S> {
        type Output = Self;
        #[inline(always)]
        fn sub(self, rhs: Self) -> Self {
            Self {
                inner: self.inner - rhs.inner,
            }
        }
    }

    impl<S: Simd> Mul for F32Vec<S> {
        type Output = Self;
        #[inline(always)]
        fn mul(self, rhs: Self) -> Self {
            Self {
                inner: self.inner * rhs.inner,
            }
        }
    }

    impl<S: Simd> Add<f32> for F32Vec<S> {
        type Output = Self;
        #[inline(always)]
        fn add(self, rhs: f32) -> Self {
            Self {
                inner: self.inner + rhs,
            }
        }
    }

    impl<S: Simd> Mul<f32> for F32Vec<S> {
        type Output = Self;
        #[inline(always)]
        fn mul(self, rhs: f32) -> Self {
            Self {
                inner: self.inner * rhs,
            }
        }
    }

    #[inline(always)]
    pub(crate) fn reconstruct_coefficients<S: Simd>(
        simd: S,
        coefficients: &[i32],
        bit_positions: &[i32],
        irreversible: bool,
        step: f32,
        out: &mut [f32],
    ) {
        use fearless_simd::{Bytes, f32x8, i32x8};

        let coefficients = i32x8::from_slice(simd, &coefficients[..LANES]);
        let bit_positions = i32x8::from_slice(simd, &bit_positions[..LANES]);
        let zero = i32x8::splat(simd, 0);
        let zero_f32 = f32x8::splat(simd, 0.0);

        let magnitude = coefficients & i32x8::splat(simd, i32::MAX);
        let sign = coefficients & i32x8::splat(simd, i32::MIN);
        let mut offset: f32x8<S> = ((bit_positions + i32x8::splat(simd, 126)) << 23).bitcast();
        if !irreversible {
            offset = simd.select_f32x8(simd.simd_eq_i32x8(bit_positions, zero), zero_f32, offset);
        }

        let unsigned: i32x8<S> = (simd.cvt_f32_i32x8(magnitude) + offset).bitcast();
        let value: f32x8<S> = (unsigned | sign).bitcast();
        simd.select_f32x8(simd.simd_eq_i32x8(magnitude, zero), zero_f32, value * step)
            .store_slice(&mut out[..LANES]);
    }

    const THREE_WAY: [[[u8; 16]; 3]; 3] = three_way_indices();

    #[inline(always)]
    pub(super) fn round_and_interleave<S: Simd, const N: usize>(
        simd: S,
        channels: [&[f32]; N],
        scale: f32,
        out: &mut [u8],
    ) {
        // TODO: This can be optimized on ARM by specializing it.
        match N {
            1 => to_u8(simd, channels[0], scale).store_slice(out),
            2 => {
                let (low, high) = simd.interleave_u8x16(
                    to_u8(simd, channels[0], scale),
                    to_u8(simd, channels[1], scale),
                );
                let (out_low, out_high) = out.split_at_mut(16);
                low.store_slice(out_low);
                high.store_slice(out_high);
            }
            3 => {
                let (c0, c1, c2) = (
                    to_u8(simd, channels[0], scale),
                    to_u8(simd, channels[1], scale),
                    to_u8(simd, channels[2], scale),
                );
                for (out, [i0, i1, i2]) in out.as_chunks_mut::<16>().0.iter_mut().zip(THREE_WAY) {
                    let interleaved = c0.swizzle_dyn_precise(i0)
                        | c1.swizzle_dyn_precise(i1)
                        | c2.swizzle_dyn_precise(i2);
                    interleaved.store_slice(out);
                }
            }
            4 => {
                let channels = [
                    to_u8(simd, channels[0], scale),
                    to_u8(simd, channels[1], scale),
                    to_u8(simd, channels[2], scale),
                    to_u8(simd, channels[3], scale),
                ];
                simd.store_four_interleaved_u8x16(channels, out.try_into().unwrap());
            }
            _ => unreachable!(),
        }
    }

    #[inline(always)]
    fn to_u8<S: Simd>(simd: S, values: &[f32], scale: f32) -> fearless_simd::u8x16<S> {
        let scale = fearless_simd::f32x8::splat(simd, scale);
        let half = fearless_simd::f32x8::splat(simd, 0.5);
        let convert = {
            #[inline(always)]
            |i: usize| {
                let v = fearless_simd::f32x8::from_slice(simd, &values[i..i + 8]) * scale + half;

                // On NEON, the unsigned conversion and the narrowing saturate by themselves,
                // which saves the explicit clamping.
                #[cfg(target_arch = "aarch64")]
                {
                    let (a, b) = simd.split_u32x8(simd.cvt_u32_precise_f32x8(v));
                    simd.saturating_narrow_u32x4(a, b)
                }

                #[cfg(not(target_arch = "aarch64"))]
                {
                    use fearless_simd::Bytes;

                    let zero = fearless_simd::f32x8::splat(simd, 0.0);
                    let max = fearless_simd::f32x8::splat(simd, 255.0);
                    let (a, b) = simd.split_i32x8(
                        simd.cvt_i32_f32x8(simd.min_f32x8(simd.max_f32x8(v, zero), max)),
                    );
                    simd.relaxed_narrow_i32x4(a, b).bitcast()
                }
            }
        };
        // A relaxed narrow here makes LLVM fuse both steps into a 32-to-8-bit truncation,
        // which it scalarizes on wasm.
        simd.saturating_narrow_u16x8(convert(0), convert(8))
    }

    const fn three_way_indices() -> [[[u8; 16]; 3]; 3] {
        let mut indices = [[[0x80; 16]; 3]; 3];
        let mut i = 0;
        while i < 48 {
            indices[i / 16][i % 3][i % 16] = (i / 3) as u8;
            i += 1;
        }
        indices
    }
}

#[cfg(not(any(feature = "simd", feature = "jxl-simd")))]
mod inner {
    use core::marker::PhantomData;
    use core::ops::{Add, Mul, Sub};

    const LANES: usize = 8;

    pub(crate) trait Simd: Copy + Clone {
        const LANES: usize = LANES;
        const U8_LANES: usize = 16;
    }

    #[derive(Copy, Clone)]
    pub(crate) struct ScalarSimd;
    impl Simd for ScalarSimd {}

    pub(crate) struct Level;
    impl Level {
        #[inline(always)]
        pub(crate) fn new() -> Self {
            Self
        }
    }

    #[derive(Copy, Clone)]
    #[repr(C, align(32))]
    pub(crate) struct F32Vec<S: Simd> {
        val: [f32; LANES],
        _marker: PhantomData<S>,
    }

    impl<S: Simd> F32Vec<S> {
        #[inline(always)]
        pub(crate) fn from_slice(_simd: S, slice: &[f32]) -> Self {
            let mut val = [0.0_f32; LANES];
            val.copy_from_slice(&slice[..LANES]);
            Self {
                val,
                _marker: PhantomData,
            }
        }

        #[inline(always)]
        pub(crate) fn splat(_simd: S, value: f32) -> Self {
            Self {
                val: [value; LANES],
                _marker: PhantomData,
            }
        }

        #[inline(always)]
        pub(crate) fn mul_add(self, mul: Self, addend: Self) -> Self {
            let result =
                core::array::from_fn(|i| super::mul_add(self.val[i], mul.val[i], addend.val[i]));
            Self {
                val: result,
                _marker: PhantomData,
            }
        }

        #[inline(always)]
        pub(crate) fn floor(self) -> Self {
            let result = core::array::from_fn(|i| super::floor_f32(self.val[i]));
            Self {
                val: result,
                _marker: PhantomData,
            }
        }

        #[inline(always)]
        pub(crate) fn store(self, slice: &mut [f32]) {
            slice[..LANES].copy_from_slice(&self.val);
        }

        #[inline(always)]
        pub(crate) fn store_interleaved_2(self, other: Self, slice: &mut [f32]) {
            let (low, high) = slice.split_at_mut(LANES);
            low[..LANES].copy_from_slice(&[
                self.val[0],
                other.val[0],
                self.val[1],
                other.val[1],
                self.val[2],
                other.val[2],
                self.val[3],
                other.val[3],
            ]);
            high[..LANES].copy_from_slice(&[
                self.val[4],
                other.val[4],
                self.val[5],
                other.val[5],
                self.val[6],
                other.val[6],
                self.val[7],
                other.val[7],
            ]);
        }

        // Moves all lanes up by one and fills the first with the last one of `previous`.
        #[inline(always)]
        pub(crate) fn shift_in(self, previous: Self) -> Self {
            let result = core::array::from_fn(|i| match i {
                0 => previous.val[LANES - 1],
                _ => self.val[i - 1],
            });
            Self {
                val: result,
                _marker: PhantomData,
            }
        }

        #[inline(always)]
        pub(crate) fn min(self, other: Self) -> Self {
            let result = core::array::from_fn(|i| super::min_f32(self.val[i], other.val[i]));
            Self {
                val: result,
                _marker: PhantomData,
            }
        }

        #[inline(always)]
        pub(crate) fn max(self, other: Self) -> Self {
            let result = core::array::from_fn(|i| super::max_f32(self.val[i], other.val[i]));
            Self {
                val: result,
                _marker: PhantomData,
            }
        }
    }

    impl<S: Simd> Add for F32Vec<S> {
        type Output = Self;
        #[inline(always)]
        fn add(self, rhs: Self) -> Self {
            let result = core::array::from_fn(|i| self.val[i] + rhs.val[i]);
            Self {
                val: result,
                _marker: PhantomData,
            }
        }
    }

    impl<S: Simd> Sub for F32Vec<S> {
        type Output = Self;
        #[inline(always)]
        fn sub(self, rhs: Self) -> Self {
            let result = core::array::from_fn(|i| self.val[i] - rhs.val[i]);
            Self {
                val: result,
                _marker: PhantomData,
            }
        }
    }

    impl<S: Simd> Mul for F32Vec<S> {
        type Output = Self;
        #[inline(always)]
        fn mul(self, rhs: Self) -> Self {
            let result = core::array::from_fn(|i| self.val[i] * rhs.val[i]);
            Self {
                val: result,
                _marker: PhantomData,
            }
        }
    }

    impl<S: Simd> Add<f32> for F32Vec<S> {
        type Output = Self;
        #[inline(always)]
        fn add(self, rhs: f32) -> Self {
            let result = core::array::from_fn(|i| self.val[i] + rhs);
            Self {
                val: result,
                _marker: PhantomData,
            }
        }
    }

    impl<S: Simd> Mul<f32> for F32Vec<S> {
        type Output = Self;
        #[inline(always)]
        fn mul(self, rhs: f32) -> Self {
            let result = core::array::from_fn(|i| self.val[i] * rhs);
            Self {
                val: result,
                _marker: PhantomData,
            }
        }
    }

    #[inline(always)]
    pub(super) fn round_and_interleave<S: Simd, const N: usize>(
        _simd: S,
        channels: [&[f32]; N],
        scale: f32,
        out: &mut [u8],
    ) {
        for (i, pixel) in out.as_chunks_mut::<N>().0.iter_mut().enumerate() {
            for (value, channel) in pixel.iter_mut().zip(channels) {
                *value = super::round_to_u8(channel[i] * scale);
            }
        }
    }

    #[inline(always)]
    pub(crate) fn reconstruct_coefficients<S: Simd>(
        _simd: S,
        coefficients: &[i32],
        bit_positions: &[i32],
        irreversible: bool,
        step: f32,
        out: &mut [f32],
    ) {
        for ((out, &coefficient), &bit_position) in
            out[..LANES].iter_mut().zip(coefficients).zip(bit_positions)
        {
            *out = super::reconstruct_coefficient(coefficient, bit_position, irreversible, step);
        }
    }

    macro_rules! simd_dispatch {
        ($level:expr, $simd:ident => $body:expr) => {{
            let _ = $level;
            let $simd = $crate::math::ScalarSimd;
            $body
        }};
    }

    pub(crate) use simd_dispatch as dispatch;
}

#[derive(Debug, Clone)]
pub(crate) struct SimdBuffer<const N: usize> {
    data: Vec<f32>,
    original_len: usize,
}

impl<const N: usize> SimdBuffer<N> {
    pub(crate) fn new(mut data: Vec<f32>) -> Self {
        let original_len = data.len();
        let padded_len = Self::padded_len(original_len);
        if padded_len > original_len {
            data.resize(padded_len, 0.0);
        }
        Self { data, original_len }
    }

    pub(crate) fn zeros(original_len: usize) -> Self {
        let padded_len = Self::padded_len(original_len);
        let data = vec![0.0; padded_len];
        Self { data, original_len }
    }

    pub(crate) fn truncated(&self) -> &[f32] {
        &self.data[..self.original_len]
    }

    pub(crate) fn swap_data(&mut self, data: &mut Vec<f32>) {
        debug_assert_eq!(data.len(), self.original_len);

        core::mem::swap(&mut self.data, data);
        self.data.resize(Self::padded_len(self.original_len), 0.0);
    }

    fn padded_len(original_len: usize) -> usize {
        let remainder = original_len % N;
        let padding = N - remainder;
        original_len + padding
    }
}

impl<const N: usize> core::ops::Deref for SimdBuffer<N> {
    type Target = [f32];

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.data
    }
}

impl<const N: usize> core::ops::DerefMut for SimdBuffer<N> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.data
    }
}

#[inline(always)]
pub(crate) fn interleave_to_u8<S: Simd, const N: usize>(
    simd: S,
    planes: [&[f32]; N],
    scale: f32,
    out: &mut [u8],
) {
    let pixels = planes
        .iter()
        .map(|plane| plane.len())
        .fold(out.len() / N, usize::min);
    let block = S::U8_LANES;
    let blocks = pixels - pixels % block;
    let (out_blocks, tail) = out[..pixels * N].split_at_mut(blocks * N);

    match N {
        1 => {
            for (out_chunk, c0) in out_blocks
                .chunks_exact_mut(block)
                .zip(planes[0][..blocks].chunks_exact(block))
            {
                round_and_interleave(simd, [c0], scale, out_chunk);
            }
        }
        2 => {
            for ((out_chunk, c0), c1) in out_blocks
                .chunks_exact_mut(block * 2)
                .zip(planes[0][..blocks].chunks_exact(block))
                .zip(planes[1][..blocks].chunks_exact(block))
            {
                round_and_interleave(simd, [c0, c1], scale, out_chunk);
            }
        }
        3 => {
            for (((out_chunk, c0), c1), c2) in out_blocks
                .chunks_exact_mut(block * 3)
                .zip(planes[0][..blocks].chunks_exact(block))
                .zip(planes[1][..blocks].chunks_exact(block))
                .zip(planes[2][..blocks].chunks_exact(block))
            {
                round_and_interleave(simd, [c0, c1, c2], scale, out_chunk);
            }
        }
        4 => {
            for ((((out_chunk, c0), c1), c2), c3) in out_blocks
                .chunks_exact_mut(block * 4)
                .zip(planes[0][..blocks].chunks_exact(block))
                .zip(planes[1][..blocks].chunks_exact(block))
                .zip(planes[2][..blocks].chunks_exact(block))
                .zip(planes[3][..blocks].chunks_exact(block))
            {
                round_and_interleave(simd, [c0, c1, c2, c3], scale, out_chunk);
            }
        }
        _ => unreachable!(),
    }

    for (i, pixel) in tail.as_chunks_mut::<N>().0.iter_mut().enumerate() {
        for (value, plane) in pixel.iter_mut().zip(planes) {
            *value = round_to_u8(plane[blocks + i] * scale);
        }
    }
}

#[inline(always)]
#[cfg_attr(any(feature = "simd", feature = "jxl-simd"), allow(dead_code))]
pub(crate) fn mul_add(a: f32, b: f32, c: f32) -> f32 {
    #[cfg(all(
        feature = "std",
        any(
            all(
                any(target_arch = "x86", target_arch = "x86_64"),
                target_feature = "fma"
            ),
            all(target_arch = "aarch64", target_feature = "neon")
        )
    ))]
    {
        f32::mul_add(a, b, c)
    }
    #[cfg(not(all(
        feature = "std",
        any(
            all(
                any(target_arch = "x86", target_arch = "x86_64"),
                target_feature = "fma"
            ),
            all(target_arch = "aarch64", target_feature = "neon")
        )
    )))]
    {
        a * b + c
    }
}

#[inline(always)]
#[cfg_attr(any(feature = "simd", feature = "jxl-simd"), allow(dead_code))]
pub(crate) fn floor_f32(x: f32) -> f32 {
    #[cfg(feature = "std")]
    {
        x.floor()
    }
    #[cfg(not(feature = "std"))]
    {
        let xi = x as i32;
        let xf = xi as f32;
        if x < xf { xf - 1.0 } else { xf }
    }
}

#[inline(always)]
pub(crate) fn round_to_u8(x: f32) -> u8 {
    (x + 0.5) as u8
}

#[inline(always)]
pub(crate) fn pow2i(exp: i32) -> f32 {
    if exp >= 0 {
        (1_u32 << exp) as f32
    } else {
        1.0 / (1_u32 << -exp) as f32
    }
}

#[inline(always)]
#[cfg_attr(any(feature = "simd", feature = "jxl-simd"), allow(dead_code))]
pub(crate) fn reconstruct_coefficient(
    coefficient: i32,
    bit_position: i32,
    irreversible: bool,
    step: f32,
) -> f32 {
    let magnitude = coefficient & i32::MAX;
    if magnitude == 0 {
        return 0.0;
    }

    let offset = if irreversible || bit_position != 0 {
        f32::from_bits(((bit_position + 126) << 23) as u32)
    } else {
        0.0
    };
    let value = (magnitude as f32 + offset).to_bits() | (coefficient & i32::MIN) as u32;

    f32::from_bits(value) * step
}

#[inline(always)]
#[cfg_attr(any(feature = "simd", feature = "jxl-simd"), allow(dead_code))]
fn min_f32(a: f32, b: f32) -> f32 {
    #[cfg(feature = "std")]
    {
        a.min(b)
    }
    #[cfg(not(feature = "std"))]
    {
        if a < b { a } else { b }
    }
}

#[inline(always)]
#[cfg_attr(any(feature = "simd", feature = "jxl-simd"), allow(dead_code))]
fn max_f32(a: f32, b: f32) -> f32 {
    #[cfg(feature = "std")]
    {
        a.max(b)
    }
    #[cfg(not(feature = "std"))]
    {
        if a > b { a } else { b }
    }
}

pub(crate) use inner::*;

#[cfg(test)]
mod tests {
    use super::*;

    fn verify_f32_ops<S: Simd>(simd: S) {
        let len = S::LANES;
        let a: Vec<f32> = (0..len).map(|i| i as f32 * 1.25 - 3.7).collect();
        let b: Vec<f32> = (0..len).map(|i| (i as f32 + 1.0) * 0.5).collect();
        let c: Vec<f32> = (0..len).map(|i| -(i as f32) * 0.75 + 2.0).collect();

        let va = F32Vec::from_slice(simd, &a);
        let vb = F32Vec::from_slice(simd, &b);
        let vc = F32Vec::from_slice(simd, &c);

        let mut out = vec![0.0; len];

        (va + vb).store(&mut out);
        for i in 0..len {
            assert_eq!(out[i], a[i] + b[i]);
        }

        (va - vb).store(&mut out);
        for i in 0..len {
            assert_eq!(out[i], a[i] - b[i]);
        }

        (va * vb).store(&mut out);
        for i in 0..len {
            assert_eq!(out[i], a[i] * b[i]);
        }

        ((va + 2.0) * 0.25).floor().store(&mut out);
        for i in 0..len {
            assert_eq!(out[i], floor_f32((a[i] + 2.0) * 0.25));
        }

        va.mul_add(vb, vc).store(&mut out);
        for i in 0..len {
            assert!((out[i] - (a[i] * b[i] + c[i])).abs() < 1e-5);
        }

        va.max(vc).min(vb).store(&mut out);
        for i in 0..len {
            let expected = min_f32(max_f32(a[i], c[i]), b[i]);
            assert_eq!(out[i], expected);
        }

        va.shift_in(vb).store(&mut out);
        assert_eq!(out[0], b[len - 1]);
        assert_eq!(out[1..], a[..len - 1]);

        let mut interleaved = vec![0.0; 2 * len];
        va.store_interleaved_2(vb, &mut interleaved);
        for i in 0..len {
            assert_eq!(interleaved[2 * i], a[i]);
            assert_eq!(interleaved[2 * i + 1], b[i]);
        }
    }

    fn verify_interleave<S: Simd, const N: usize>(simd: S) {
        let special = [
            -100.0_f32,
            -0.6,
            -0.5,
            -0.1,
            -0.0,
            0.0,
            0.4999,
            0.5,
            1.5,
            2.5,
            127.5,
            254.4999,
            254.5,
            255.0,
            255.5,
            300.0,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
        ];

        for scale in [1.0_f32, 255.0 / 1023.0, 255.0 / 4095.0] {
            for len in [0, 1, 7, 15, 16, 17, 31, 32, 33, 63, 64, 65, 100] {
                let planes_owned: [Vec<f32>; N] = core::array::from_fn(|c| {
                    (0..len)
                        .map(|i| {
                            if i < special.len() {
                                special[(i + c * 3) % special.len()]
                            } else {
                                ((i * 7 + c * 31) % 300) as f32 - 20.0 + (i % 5) as f32 * 0.25
                            }
                        })
                        .collect()
                });
                let planes: [&[f32]; N] = core::array::from_fn(|c| planes_owned[c].as_slice());

                let mut actual = vec![0xAA_u8; len * N];
                interleave_to_u8(simd, planes, scale, &mut actual);

                let mut expected = vec![0_u8; len * N];
                for i in 0..len {
                    for c in 0..N {
                        expected[i * N + c] = round_to_u8(planes[c][i] * scale);
                    }
                }

                assert_eq!(
                    actual, expected,
                    "mismatch for N={N}, len={len}, scale={scale}"
                );
            }
        }
    }

    fn verify_reconstruct<S: Simd>(simd: S) {
        let magnitudes = [0, 1, 2, 3, 7, 100, 255, 1 << 20, (1 << 24) + 1, i32::MAX];
        let len = S::LANES;

        for irreversible in [false, true] {
            for step in [1.0_f32, 0.0078125, 3.7] {
                for start in 0..magnitudes.len() * 2 * 32 {
                    let coefficients: Vec<i32> = (0..len)
                        .map(|i| {
                            let n = start + i * 7;
                            let magnitude = magnitudes[n % magnitudes.len()];
                            let sign = if (n / magnitudes.len()) % 2 == 1 {
                                i32::MIN
                            } else {
                                0
                            };
                            magnitude | sign
                        })
                        .collect();
                    let bit_positions: Vec<i32> =
                        (0..len).map(|i| ((start + i * 3) % 32) as i32).collect();

                    let mut out = vec![f32::NAN; len];
                    reconstruct_coefficients(
                        simd,
                        &coefficients,
                        &bit_positions,
                        irreversible,
                        step,
                        &mut out,
                    );

                    for i in 0..len {
                        let expected = reconstruct_coefficient(
                            coefficients[i],
                            bit_positions[i],
                            irreversible,
                            step,
                        );
                        assert_eq!(
                            out[i].to_bits(),
                            expected.to_bits(),
                            "coefficient {:#x}, bit position {}, irreversible {irreversible}, step {step}",
                            coefficients[i],
                            bit_positions[i],
                        );
                    }
                }
            }
        }
    }

    fn verify_all<S: Simd>(simd: S) {
        verify_f32_ops(simd);
        verify_reconstruct(simd);
        verify_interleave::<S, 1>(simd);
        verify_interleave::<S, 2>(simd);
        verify_interleave::<S, 3>(simd);
        verify_interleave::<S, 4>(simd);
    }

    #[test]
    fn active_level_matches_scalar() {
        dispatch!(Level::new(), simd => verify_all(simd));
    }

    #[cfg(feature = "jxl-simd")]
    #[test]
    fn all_jxl_descriptors_match_scalar() {
        use jxl_simd::SimdDescriptor;

        jxl_simd::ScalarDescriptor::new().unwrap().call(verify_all);

        #[cfg(target_arch = "x86_64")]
        {
            if let Some(d) = jxl_simd::Sse42Descriptor::new() {
                d.call(verify_all);
            }
            if let Some(d) = jxl_simd::AvxDescriptor::new() {
                d.call(verify_all);
            }
            if let Some(d) = jxl_simd::Avx512Descriptor::new() {
                d.call(verify_all);
            }
        }

        #[cfg(target_arch = "aarch64")]
        {
            if let Some(d) = jxl_simd::NeonDescriptor::new() {
                d.call(verify_all);
            }
        }

        #[cfg(target_arch = "wasm32")]
        {
            if let Some(d) = jxl_simd::Simd128Descriptor::new() {
                d.call(verify_all);
            }
        }
    }
}
