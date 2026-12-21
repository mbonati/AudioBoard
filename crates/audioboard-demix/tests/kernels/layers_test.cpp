#include "layers.hpp"
#include "ref_layers.hpp"
#include <cstdio>
#include <random>
static std::mt19937 rng(11);
template <class T> void fill(T &t, float s = 0.5f, float off = 0) { std::normal_distribution<float> d(0, 1); for (long i = 0; i < t.size(); ++i) t.data()[i] = d(rng) * s + off; }
static int fails = 0;
template <class A, class B> void cmp(const char *name, const A &a, const B &b, double tol = 2e-5) {
  bool same = a.size() == b.size();
  double md = 0, mx = 0;
  if (same) for (long i = 0; i < a.size(); ++i) { md = std::max(md, (double)std::abs(a.data()[i] - b.data()[i])); mx = std::max(mx, (double)std::abs(b.data()[i])); }
  bool ok = same && md <= tol * std::max(1.0, mx);
  if (!ok) fails++;
  printf("%-4s %-36s maxdiff %.2e (max %.2f)\n", ok ? "ok" : "FAIL", name, md, mx);
}
int main() {
  { Eigen::Tensor3dXf x(37, 48, 29); fill(x, 2, 0.7f); Eigen::Tensor1dXf w(48), b(48); fill(w); fill(b);
    cmp("group_norm g1", demucscpp::group_norm(x, w, b, 1, 1e-5), demucs_ref::group_norm(x, w, b, 1, 1e-5));
    cmp("group_norm g4", demucscpp::group_norm(x, w, b, 4, 1e-5), demucs_ref::group_norm(x, w, b, 4, 1e-5));
    cmp("group_norm_fused_gelu", demucscpp::group_norm_fused_gelu(x, w, b, 1e-5), demucs_ref::group_norm_fused_gelu(x, w, b, 1e-5));
    Eigen::Tensor1dXf s(48); fill(s);
    cmp("layer_scale", demucscpp::layer_scale(x, s), demucs_ref::layer_scale(x, s));
    Eigen::Tensor1dXf lw(29), lb(29); fill(lw); fill(lb);
    cmp("layer_norm (37,48,29)", demucscpp::layer_norm(x, lw, lb, 1e-5), demucs_ref::layer_norm(x, lw, lb, 1e-5));
    cmp("glu dim 1", demucscpp::glu(x, 1), demucs_ref::glu(x, 1));
    cmp("gelu", demucscpp::gelu(x), demucs_ref::gelu(x));
  }
  { Eigen::Tensor3dXf x(36, 5, 7); fill(x, 3);
    cmp("glu dim 0", demucscpp::glu(x, 0), demucs_ref::glu(x, 0));
    Eigen::Tensor3dXf x2(3, 5, 8); fill(x2, 3);
    cmp("glu dim 2", demucscpp::glu(x2, 2), demucs_ref::glu(x2, 2)); }
  { Eigen::Tensor3dXf x(1, 300, 64); fill(x, 1.5f, 0.2f); Eigen::Tensor1dXf w(64), b(64); fill(w); fill(b);
    cmp("layer_norm (1,300,64)", demucscpp::layer_norm(x, w, b, 1e-5), demucs_ref::layer_norm(x, w, b, 1e-5)); }
  for (int self = 0; self < 2; ++self) {
    const int T = 300, S = self ? 300 : 211, C = 64, H = 256, NH = 8;
    Eigen::Tensor3dXf q(1, T, C), k(1, S, C); fill(q); fill(k);
    if (self) k = q;
    Eigen::Tensor1dXf n1w(C), n1b(C), n2w(C), n2b(C), n3w(C), n3b(C), now_(C), nob(C);
    for (auto *t : {&n1w, &n2w, &n3w, &now_}) fill(*t, 0.2f, 1);
    for (auto *t : {&n1b, &n2b, &n3b, &nob}) fill(*t, 0.2f);
    Eigen::MatrixXf ipw(3 * C, C), opw(C, C), l1w(H, C), l2w(C, H); fill(ipw, 0.15f); fill(opw, 0.15f); fill(l1w, 0.15f); fill(l2w, 0.1f);
    Eigen::VectorXf ipb(3 * C), opb(C), g1(C), l1b(H), l2b(C), g2(C); fill(ipb, 0.1f); fill(opb, 0.1f); fill(g1, 0.1f, 0.3f); fill(l1b, 0.1f); fill(l2b, 0.1f); fill(g2, 0.1f, 0.3f);
    Eigen::Tensor3dXf qa = q, qb = q;
    demucscpp::common_encoder_layer(qa, self ? qa : k, n1w, n1b, n2w, n2b, ipw, ipb, opw, opb, g1, n3w, n3b, l1w, l1b, l2w, l2b, g2, now_, nob, NH, 1e-5, self);
    demucs_ref::common_encoder_layer(qb, self ? qb : k, n1w, n1b, n2w, n2b, ipw, ipb, opw, opb, g1, n3w, n3b, l1w, l1b, l2w, l2b, g2, now_, nob, NH, 1e-5, self);
    cmp(self ? "encoder layer (self)" : "encoder layer (cross)", qa, qb, 1e-4);
  }
  printf("%d failure(s)\n", fails);
  return fails != 0;
}
