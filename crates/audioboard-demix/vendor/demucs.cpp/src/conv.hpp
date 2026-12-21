#ifndef CONV_HPP
#define CONV_HPP

// AudioBoard: the convolutions rewritten for speed. Upstream built one
// im2col matrix for a whole layer (hundreds of MB, filled with strided
// reads), copied and shuffled the weights on every call, and ran the
// transposed convolutions as a GEMM over a mostly-zero matrix four times
// larger than needed. Here:
//  - tensors are column-major, so a (C, H, W) input keeps its C channels
//    contiguous: im2col copies whole channel runs, in tiles of columns
//    that stay in cache, straight into the GEMM;
//  - a (Cout, Cin, KH, KW) weight tensor already is the (Cout, Cin*KH*KW)
//    matrix that order needs, so it is mapped, not copied;
//  - the GEMM writes the (Cout, H, W) output in place;
//  - transposed convolutions multiply the input once and scatter-add the
//    kernel taps (col2im).
// Shapes, padding and the arithmetic are upstream's (including its ceil()
// in the output size and its zero rows after a dilated convolution).

#include "model.hpp"
#include "tensor.hpp"
#include "audioboard_math.hpp"
#include <Eigen/Dense>
#include <algorithm>
#include <cmath>
#include <cstring>
#include <iostream>
#include <unsupported/Eigen/CXX11/Tensor>

namespace demucscpp
{

namespace convfast
{

inline float gelu(float v)
{
    return 0.5f * v * (1.0f + std::erf(v / std::sqrt(2.0f)));
}

// Columns per im2col tile: about 4 MB of floats, at least 64.
inline long tile_columns(long k, long n)
{
    long t = (1L << 20) / std::max(k, 1L);
    return std::max(64L, std::min(t, n));
}

// y (Cout, Hc, Wc), column-major, from x (Cin, H, W) and a weight
// (Cout, Cin, KH, KW): y = W * im2col(x) + b.
template <int KH, int KW, int SH, int SW, int PH, int PW, int DH, int DW>
void conv2d_into(const float *x, int cin, int h, int w, const float *wt,
                 const float *b, int cout, float *y, int hc, int wc)
{
    const long k = (long)cin * KH * KW;
    const long n = (long)hc * wc;
    Eigen::Map<const Eigen::MatrixXf> wm(wt, cout, k);
    Eigen::Map<Eigen::MatrixXf> ym(y, cout, n);

    if (KH == 1 && KW == 1 && SH == 1 && SW == 1 && PH == 0 && PW == 0 &&
        hc == h && wc == w)
    {
        Eigen::Map<const Eigen::MatrixXf> xm(x, cin, n);
        ym.noalias() = wm * xm;
    }
    else
    {
        const long tile = tile_columns(k, n);
        Eigen::MatrixXf cols(k, tile);
        const size_t run = sizeof(float) * (size_t)cin;
        for (long n0 = 0; n0 < n; n0 += tile)
        {
            const long nb = std::min(tile, n - n0);
            for (long j = 0; j < nb; ++j)
            {
                const long col = n0 + j;
                const int oh = (int)(col % hc);
                const int ow = (int)(col / hc);
                float *dst = cols.data() + k * j;
                for (int kw = 0; kw < KW; ++kw)
                {
                    const int iw = ow * SW + kw * DW - PW;
                    for (int kh = 0; kh < KH; ++kh)
                    {
                        const int ih = oh * SH + kh * DH - PH;
                        float *d = dst + (long)cin * (kh + KH * kw);
                        if (ih >= 0 && ih < h && iw >= 0 && iw < w)
                        {
                            std::memcpy(d, x + (long)cin * (ih + (long)h * iw),
                                        run);
                        }
                        else
                        {
                            std::memset(d, 0, run);
                        }
                    }
                }
            }
            Eigen::Map<Eigen::MatrixXf> yb(y + (long)cout * n0, cout, nb);
            yb.noalias() = wm * cols.leftCols(nb);
        }
    }

    Eigen::Map<const Eigen::VectorXf> bv(b, cout);
    ym.colwise() += bv;
}

// Upstream's output size: ceil, and no dilation (the extra rows of a
// dilated convolution stay zero).
inline int out_size(int in, int k, int s, int p)
{
    return static_cast<int>(std::ceil((float)(in + 2 * p - (k - 1) - 1) / s)) +
           1;
}

// The rows im2col computes (with dilation).
inline int col_size(int in, int k, int s, int p, int d)
{
    return static_cast<int>(
               std::ceil((in + 2 * p - d * (k - 1) - 1) / float(s)) + 1);
}

inline void apply_gelu(float *p, long n) { audioboard::gelu(p, n); }

// conv2d of x (Cin, H, W), weight (Cout, Cin, KH, KW), into y, which holds
// (Cout, hout, wout) floats (see out_size).
template <int CIN, int COUT, int KH, int KW, int SH, int SW, int PH, int PW,
          int DH, int DW, bool GELU>
void conv2d_run(const float *x, int h, int w, const float *wt, const float *b,
                float *y)
{
    const int hout = out_size(h, KH, SH, PH);
    const int wout = out_size(w, KW, SW, PW);
    const int hc = std::min(hout, col_size(h, KH, SH, PH, DH));
    const int wc = std::min(wout, col_size(w, KW, SW, PW, DW));
    if (hc == hout && wc == wout)
    {
        conv2d_into<KH, KW, SH, SW, PH, PW, DH, DW>(x, CIN, h, w, wt, b, COUT,
                                                    y, hc, wc);
    }
    else
    {
        Eigen::Tensor3dXf part(COUT, hc, wc);
        conv2d_into<KH, KW, SH, SW, PH, PW, DH, DW>(x, CIN, h, w, wt, b, COUT,
                                                    part.data(), hc, wc);
        std::memset(y, 0, sizeof(float) * (size_t)COUT * hout * wout);
        for (int q = 0; q < wc; ++q)
        {
            std::memcpy(y + (long)COUT * hout * q,
                        part.data() + (long)COUT * hc * q,
                        sizeof(float) * (size_t)COUT * hc);
        }
    }
    if (GELU)
    {
        apply_gelu(y, (long)COUT * hout * wout);
    }
}

inline int tr_out_size(int in, int k, int s, int p, int d)
{
    return (in - 1) * s + (k + (k - 1) * (d - 1)) - 2 * p;
}

// Transposed conv2d of x (Cin, H, W), weight (Cin, Cout, KH, KW), into y,
// which holds (Cout, hout, wout) floats (see tr_out_size).
template <int CIN, int COUT, int KH, int KW, int SH, int SW, int PH, int PW,
          int DH, int DW, bool GELU>
void conv2d_tr_run(const float *x, int h, int w, const float *wt,
                   const float *b, float *y)
{
    const int hout = tr_out_size(h, KH, SH, PH, DH);
    const int wout = tr_out_size(w, KW, SW, PW, DW);
    const long cells = (long)hout * wout;
    for (long i = 0; i < cells; ++i)
    {
        std::memcpy(y + (long)COUT * i, b, sizeof(float) * COUT);
    }

    const long rows = (long)COUT * KH * KW;
    const long n = (long)h * w;
    Eigen::Map<const Eigen::MatrixXf> wm(wt, CIN, rows);
    const long tile = tile_columns(std::max<long>(rows, CIN), n);
    Eigen::MatrixXf cols(rows, tile);
    for (long n0 = 0; n0 < n; n0 += tile)
    {
        const long nb = std::min(tile, n - n0);
        Eigen::Map<const Eigen::MatrixXf> xb(x + (long)CIN * n0, CIN, nb);
        cols.leftCols(nb).noalias() = wm.transpose() * xb;
        for (long j = 0; j < nb; ++j)
        {
            const long col = n0 + j;
            const int ih = (int)(col % h);
            const int iw = (int)(col / h);
            const float *src = cols.data() + rows * j;
            for (int kw = 0; kw < KW; ++kw)
            {
                const int ow = iw * SW + kw * DW - PW;
                if (ow < 0 || ow >= wout)
                {
                    continue;
                }
                for (int kh = 0; kh < KH; ++kh)
                {
                    const int oh = ih * SH + kh * DH - PH;
                    if (oh < 0 || oh >= hout)
                    {
                        continue;
                    }
                    float *d = y + (long)COUT * (oh + (long)hout * ow);
                    const float *s = src + (long)COUT * (kh + KH * kw);
                    for (int o = 0; o < COUT; ++o)
                    {
                        d[o] += s[o];
                    }
                }
            }
        }
    }
    if (GELU)
    {
        apply_gelu(y, (long)COUT * cells);
    }
}

// conv1d (and its transpose) over x (B, C, L), weight (Cout, Cin, K) or
// (Cin, Cout, K): a conv2d on (C, L, B) with a (K, 1) kernel, the weight
// being the same memory as its (.., .., K, 1) 4D form. With B == 1 the
// (C, L, 1) and (1, C, L) layouts are the same memory: no shuffles.
template <int CIN, int COUT, int K, int S, int P, int D, bool TR, bool GELU>
Eigen::Tensor3dXf conv1d_any(const Eigen::Tensor3dXf &x,
                             const Eigen::Tensor3dXf &w,
                             const Eigen::Tensor1dXf &b)
{
    const int batch = (int)x.dimension(0);
    const int len = (int)x.dimension(2);
    const int lout = TR ? tr_out_size(len, K, S, P, D) : out_size(len, K, S, P);

    const float *xin = x.data();
    Eigen::Tensor3dXf x_shuff;
    if (batch != 1)
    {
        x_shuff = x.shuffle(Eigen::array<int, 3>({1, 2, 0}));
        xin = x_shuff.data();
    }

    // (Cout, L, 1) and (1, Cout, L) are the same memory
    Eigen::Tensor3dXf y = batch == 1 ? Eigen::Tensor3dXf(1, COUT, lout)
                                     : Eigen::Tensor3dXf(COUT, lout, batch);
    if (TR)
    {
        conv2d_tr_run<CIN, COUT, K, 1, S, 1, P, 0, D, 1, GELU>(
            xin, len, batch, w.data(), b.data(), y.data());
    }
    else
    {
        conv2d_run<CIN, COUT, K, 1, S, 1, P, 0, D, 1, GELU>(
            xin, len, batch, w.data(), b.data(), y.data());
    }
    if (batch != 1)
    {
        Eigen::Tensor3dXf y_shuf = y.shuffle(Eigen::array<int, 3>({2, 0, 1}));
        return y_shuf;
    }
    return y;
}

} // namespace convfast

#define AB_CONV2D(NAME, RUN, OUT, GELU)                                       \
    template <int in_channels, int out_channels, int kernel_height,            \
              int kernel_width, int stride_height, int stride_width,           \
              int pad_height, int pad_width, int dilation_height,              \
              int dilation_width>                                              \
    Eigen::Tensor3dXf NAME(const Eigen::Tensor3dXf &x,                         \
                           const Eigen::Tensor4dXf &w,                         \
                           const Eigen::Tensor1dXf &b)                         \
    {                                                                          \
        const int h = (int)x.dimension(1);                                     \
        const int wd = (int)x.dimension(2);                                    \
        Eigen::Tensor3dXf y(                                                   \
            out_channels,                                                      \
            convfast::OUT(h, kernel_height, stride_height, pad_height,         \
                          dilation_height),                                    \
            convfast::OUT(wd, kernel_width, stride_width, pad_width,           \
                          dilation_width));                                    \
        convfast::RUN<in_channels, out_channels, kernel_height, kernel_width,  \
                      stride_height, stride_width, pad_height, pad_width,      \
                      dilation_height, dilation_width, GELU>(                  \
            x.data(), h, wd, w.data(), b.data(), y.data());                    \
        return y;                                                              \
    }

namespace convfast
{
inline int out_size_d(int in, int k, int s, int p, int) { return out_size(in, k, s, p); }
} // namespace convfast

AB_CONV2D(conv2d, conv2d_run, out_size_d, false)
AB_CONV2D(conv2d_fused_gelu, conv2d_run, out_size_d, true)
AB_CONV2D(conv2d_tr, conv2d_tr_run, tr_out_size, false)
AB_CONV2D(conv2d_tr_fused_gelu, conv2d_tr_run, tr_out_size, true)

#undef AB_CONV2D

template <int in_channels, int out_channels, int kernel_size, int stride,
          int pad, int dilation>
Eigen::Tensor3dXf conv1d(const Eigen::Tensor3dXf &x, const Eigen::Tensor3dXf &w,
                         const Eigen::Tensor1dXf &b)
{
    return convfast::conv1d_any<in_channels, out_channels, kernel_size, stride,
                                pad, dilation, false, false>(x, w, b);
}

template <int in_channels, int out_channels, int kernel_size, int stride,
          int pad, int dilation>
Eigen::Tensor3dXf conv1d_fused_gelu(const Eigen::Tensor3dXf &x,
                                    const Eigen::Tensor3dXf &w,
                                    const Eigen::Tensor1dXf &b)
{
    return convfast::conv1d_any<in_channels, out_channels, kernel_size, stride,
                                pad, dilation, false, true>(x, w, b);
}

template <int in_channels, int out_channels, int kernel_size, int stride,
          int pad, int dilation>
Eigen::Tensor3dXf conv1d_tr(const Eigen::Tensor3dXf &x,
                            const Eigen::Tensor3dXf &w,
                            const Eigen::Tensor1dXf &b)
{
    return convfast::conv1d_any<in_channels, out_channels, kernel_size, stride,
                                pad, dilation, true, false>(x, w, b);
}

template <int in_channels, int out_channels, int kernel_size, int stride,
          int pad, int dilation>
Eigen::Tensor3dXf conv1d_tr_fused_gelu(const Eigen::Tensor3dXf &x,
                                       const Eigen::Tensor3dXf &w,
                                       const Eigen::Tensor1dXf &b)
{
    return convfast::conv1d_any<in_channels, out_channels, kernel_size, stride,
                                pad, dilation, true, true>(x, w, b);
}

} // namespace demucscpp

#endif // CONV_HPP
