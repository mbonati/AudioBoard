// AudioBoard's hooks into the vendored demucs.cpp (see ../README.md,
// "Changes to demucs.cpp"):
//
// - audioboard_log(): where the library's progress messages go. They went
//   to std::cout; in the app they are thrown away.
// - audioboard_shift_offset(): the random time shift Demucs applies before
//   a pass (0 … max_shift samples). The shim chooses it per thread, so that
//   the passes of the "shifts" trick each use a different, reproducible one.
#ifndef AUDIOBOARD_HOOKS_HPP
#define AUDIOBOARD_HOOKS_HPP

#include <cstdlib>
#include <ostream>

namespace audioboard
{
// The shift the next pass on this thread uses; negative: rand().
extern thread_local int next_shift;
} // namespace audioboard

inline std::ostream &audioboard_log()
{
    // A stream without a buffer: everything written to it is dropped.
    static thread_local std::ostream null_stream(nullptr);
    return null_stream;
}

inline int audioboard_shift_offset(int max_shift)
{
    if (max_shift <= 0)
    {
        return 0;
    }
    if (audioboard::next_shift >= 0)
    {
        return audioboard::next_shift % max_shift;
    }
    return std::rand() % max_shift;
}

#endif
