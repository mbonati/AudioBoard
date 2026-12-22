// AudioBoard: the activations demucs.cpp applies element by element, on
// whole runs of floats with Eigen's SIMD exp and erf (upstream called the
// scalar libm functions once per element).
#ifndef AUDIOBOARD_MATH_HPP
#define AUDIOBOARD_MATH_HPP

#include <Eigen/Dense>
#include <unsupported/Eigen/SpecialFunctions>

namespace audioboard
{

// x = 0.5 x (1 + erf(x / sqrt 2)), in place.
inline void gelu(float *x, long n)
{
    Eigen::Map<Eigen::ArrayXf> a(x, n);
    a = 0.5f * a * (1.0f + (a * 0.70710678118654752f).erf());
}

// out = a * sigmoid(g)
inline void glu(const float *a, const float *g, float *out, long n)
{
    Eigen::Map<const Eigen::ArrayXf> av(a, n);
    Eigen::Map<const Eigen::ArrayXf> gv(g, n);
    Eigen::Map<Eigen::ArrayXf> o(out, n);
    o = av * (1.0f + (-gv).exp()).inverse();
}

} // namespace audioboard

#endif
