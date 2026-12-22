// A C interface over demucs.cpp for the Rust crate (src/ffi.rs).
//
// A model is loaded once and used read-only: several threads may run
// ab_demix_run on the same model at the same time (as demucs.cpp's own
// multi-threaded programs do), each with its own buffers.

#include "model.hpp"
#include "tensor.hpp"

#include <Eigen/Dense>
#include <cstddef>
#include <cstring>
#include <exception>
#include <new>
#include <string>

#if defined(__SSE__) || defined(_M_X64) || defined(_M_IX86)
#include <xmmintrin.h>
#endif

thread_local int audioboard::next_shift = -1;

namespace
{
// Flushes denormal floats to zero on this thread while it lives: the
// network's activations decay into denormals in quiet passages, and x86
// computes on those tens of times slower. Restores the mode afterwards.
struct FlushDenormals
{
#if defined(__SSE__) || defined(_M_X64) || defined(_M_IX86)
    unsigned int saved = _mm_getcsr();
    FlushDenormals() { _mm_setcsr(saved | 0x8040); } // FTZ | DAZ
    ~FlushDenormals() { _mm_setcsr(saved); }
#elif defined(__aarch64__)
    unsigned long saved;
    FlushDenormals()
    {
        __asm__ __volatile__("mrs %0, fpcr" : "=r"(saved));
        unsigned long fz = saved | (1UL << 24);
        __asm__ __volatile__("msr fpcr, %0" : : "r"(fz));
    }
    ~FlushDenormals() { __asm__ __volatile__("msr fpcr, %0" : : "r"(saved)); }
#endif
};

// Thrown from the progress callback to stop a pass midway.
struct Cancelled
{
};

void copy_error(char *err, size_t err_len, const char *what)
{
    if (err && err_len > 0)
    {
        std::strncpy(err, what, err_len - 1);
        err[err_len - 1] = '\0';
    }
}
} // namespace

extern "C"
{
    // Progress of a pass, 0…1; returns 0 to cancel it.
    typedef int (*ab_progress_fn)(void *user, float fraction);

    enum
    {
        AB_OK = 0,
        AB_CANCELLED = 1,
        AB_ERROR = 2,
    };

    int ab_demix_sample_rate(void) { return demucscpp::SUPPORTED_SAMPLE_RATE; }

    // Loads a ggml-format HT-Demucs model (4 or 6 sources). Null on
    // failure, with the reason in err.
    void *ab_demix_load(const char *path, int *sources, char *err,
                        size_t err_len)
    {
        demucscpp::demucs_model *model = nullptr;
        try
        {
            model = new demucscpp::demucs_model();
            if (!demucscpp::load_demucs_model(path, model))
            {
                delete model;
                copy_error(err, err_len,
                           "not a Demucs v4 model, or the file is damaged");
                return nullptr;
            }
            *sources = model->is_4sources ? 4 : 6;
            return model;
        }
        catch (const std::bad_alloc &)
        {
            delete model;
            copy_error(err, err_len, "out of memory loading the model");
        }
        catch (const std::exception &e)
        {
            delete model;
            copy_error(err, err_len, e.what());
        }
        catch (...)
        {
            delete model;
            copy_error(err, err_len, "the model could not be loaded");
        }
        return nullptr;
    }

    void ab_demix_free(void *model)
    {
        delete static_cast<demucscpp::demucs_model *>(model);
    }

    // Separates n frames of stereo audio at the model's rate. `shift`: the
    // time shift of the pass, in samples (negative: random). `keep`: a bit
    // per source of the model's order, the ones to return. `out` holds
    // (sources kept) × 2 × n floats: source by source, left then right.
    int ab_demix_run(const void *model, const float *left, const float *right,
                     size_t n, int shift, unsigned keep, float *out,
                     ab_progress_fn progress,
                     void *user, char *err, size_t err_len)
    {
        const auto &m = *static_cast<const demucscpp::demucs_model *>(model);
        const int sources = m.is_4sources ? 4 : 6;
        if (n == 0)
        {
            return AB_OK;
        }
        FlushDenormals ftz;
        try
        {
            Eigen::MatrixXf audio(2, static_cast<Eigen::Index>(n));
            for (size_t i = 0; i < n; ++i)
            {
                audio(0, i) = left[i];
                audio(1, i) = right[i];
            }
            audioboard::next_shift = shift;
            demucscpp::ProgressCallback cb =
                [progress, user](float fraction, const std::string &)
            {
                if (progress && !progress(user, fraction))
                {
                    throw Cancelled{};
                }
            };
            Eigen::Tensor3dXf result = demucscpp::demucs_inference(m, audio, cb);
            audioboard::next_shift = -1;
            size_t slot = 0;
            for (int s = 0; s < sources; ++s)
            {
                if (!(keep & (1u << s)))
                {
                    continue;
                }
                for (int c = 0; c < 2; ++c, ++slot)
                {
                    float *dst = out + slot * n;
                    for (size_t i = 0; i < n; ++i)
                    {
                        dst[i] = result(s, c, static_cast<Eigen::Index>(i));
                    }
                }
            }
            return AB_OK;
        }
        catch (const Cancelled &)
        {
            audioboard::next_shift = -1;
            return AB_CANCELLED;
        }
        catch (const std::bad_alloc &)
        {
            copy_error(err, err_len, "out of memory");
        }
        catch (const std::exception &e)
        {
            copy_error(err, err_len, e.what());
        }
        catch (...)
        {
            copy_error(err, err_len, "the separation failed");
        }
        audioboard::next_shift = -1;
        return AB_ERROR;
    }
}
