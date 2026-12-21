#include "tensor.hpp"
#include "conv.hpp"
#include "ref_conv.hpp"
#include <cstdio>
#include <random>
static std::mt19937 rng(7);
template <class T> void fill(T &t) { std::normal_distribution<float> d(0, 1); for (long i = 0; i < t.size(); ++i) t.data()[i] = d(rng) * 0.3f; }
static int fails = 0;
template <class A, class B> void cmp(const char *name, const A &a, const B &b) {
  bool same = a.dimensions() == b.dimensions();
  double md = 0, mx = 0;
  if (same) for (long i = 0; i < a.size(); ++i) { md = std::max(md, (double)std::abs(a.data()[i] - b.data()[i])); mx = std::max(mx, (double)std::abs(b.data()[i])); }
  bool ok = same && md <= 1e-5 * std::max(1.0, mx);
  if (!ok) fails++;
  printf("%-4s %-40s dims %s  maxdiff %.2e  (max %.2f)\n", ok ? "ok" : "FAIL", name, same ? "same" : "DIFF", md, mx);
}
#define C1(FN, CI, CO, K, S_, P, D_, B, L, TR) { \
  Eigen::Tensor3dXf x(B, CI, L); fill(x); \
  Eigen::Tensor3dXf w(TR ? CI : CO, TR ? CO : CI, K); fill(w); Eigen::Tensor1dXf b(CO); fill(b); \
  auto n = demucscpp::FN<CI, CO, K, S_, P, D_>(x, w, b); auto r = demucs_ref::FN<CI, CO, K, S_, P, D_>(x, w, b); \
  cmp(#FN "<" #CI "," #CO "," #K "," #S_ "," #P "," #D_ "> B" #B " L" #L, n, r); }
#define C2(FN, CI, CO, KH, KW, SH, SW, PH, PW, DH, DW, H, W, TR) { \
  Eigen::Tensor3dXf x(CI, H, W); fill(x); \
  Eigen::Tensor4dXf w(TR ? CI : CO, TR ? CO : CI, KH, KW); fill(w); Eigen::Tensor1dXf b(CO); fill(b); \
  auto n = demucscpp::FN<CI, CO, KH, KW, SH, SW, PH, PW, DH, DW>(x, w, b); auto r = demucs_ref::FN<CI, CO, KH, KW, SH, SW, PH, PW, DH, DW>(x, w, b); \
  cmp(#FN "<" #CI "," #CO "," #KH "," #KW "> " #H "x" #W, n, r); }
int main() {
  for (int rep = 0; rep < 1; ++rep) {
  C1(conv1d_fused_gelu, 4, 48, 8, 4, 2, 1, 5, 37, 0)
  C1(conv1d_fused_gelu, 2, 48, 8, 4, 2, 1, 1, 203, 0)
  C1(conv1d_fused_gelu, 48, 96, 8, 4, 2, 1, 3, 64, 0)
  C1(conv1d, 48, 96, 1, 1, 0, 1, 7, 33, 0)
  C1(conv1d, 48, 96, 1, 1, 0, 1, 1, 33, 0)
  C1(conv1d, 48, 6, 3, 1, 1, 1, 6, 41, 0)
  C1(conv1d, 48, 6, 3, 1, 2, 2, 6, 41, 0)
  C1(conv1d, 48, 6, 3, 1, 2, 2, 1, 41, 0)
  C1(conv1d, 6, 96, 1, 1, 0, 1, 6, 43, 0)
  C1(conv1d, 384, 768, 8, 4, 2, 1, 1, 30, 0)
  C1(conv1d, 768, 1536, 4, 2, 1, 1, 1, 15, 0)
  C1(conv1d, 768, 1536, 4, 2, 1, 1, 1, 16, 0)
  C1(conv1d, 1536, 3072, 3, 1, 1, 1, 1, 8, 0)
  C1(conv1d, 768, 192, 3, 1, 2, 2, 1, 9, 0)
  C1(conv1d, 192, 1536, 1, 1, 0, 1, 1, 9, 0)
  C1(conv1d, 384, 512, 1, 1, 0, 1, 1, 50, 0)
  C1(conv1d, 512, 384, 1, 1, 0, 0, 1, 50, 0)
  C1(conv1d, 48, 96, 3, 1, 1, 1, 1, 77, 0)
  C1(conv1d_tr, 48, 8, 8, 4, 0, 1, 1, 50, 1)
  C1(conv1d_tr, 48, 8, 8, 4, 0, 1, 3, 21, 1)
  C1(conv1d_tr, 1536, 768, 4, 2, 0, 1, 1, 8, 1)
  C1(conv1d_tr_fused_gelu, 96, 48, 8, 4, 0, 1, 1, 33, 1)
  C1(conv1d_tr_fused_gelu, 384, 192, 8, 4, 0, 1, 1, 17, 1)
  C2(conv2d, 48, 96, 3, 3, 1, 1, 1, 1, 1, 1, 31, 23, 0)
  C2(conv2d, 384, 768, 3, 3, 1, 1, 1, 1, 1, 1, 8, 13, 0)
  C2(conv2d, 384, 768, 8, 1, 4, 1, 0, 0, 1, 1, 8, 13, 0)
  C2(conv2d_tr, 48, 16, 8, 1, 4, 1, 0, 0, 1, 1, 31, 11, 1)
  C2(conv2d_tr, 768, 384, 8, 1, 4, 1, 0, 0, 1, 1, 1, 13, 1)
  C2(conv2d_tr_fused_gelu, 96, 48, 8, 1, 4, 1, 0, 0, 1, 1, 32, 9, 1)
  }
  printf("%d failure(s)\n", fails);
  return fails != 0;
}
