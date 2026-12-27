#ifndef BRAY_TEMPORAL_H
#define BRAY_TEMPORAL_H

#include <cstddef>
#include <cstdint>

extern "C"
{

struct BrayTemporalObservation
{
    std::int32_t offset_seconds;
    std::uint32_t daylight;
};

// The kind is 0 for a local time that happens once, 1 for one that happens twice and 2 for one that the clocks skip.
// The seconds of a skipped time are both the moment when the clocks change.
struct BrayTemporalResolution
{
    std::uint32_t kind;
    std::uint32_t reserved;
    std::int64_t first_seconds;
    std::int64_t second_seconds;
};

// A zone handle stays valid until the process ends.
std::uint32_t bray_temporal_zone_load(const std::uint8_t* name, std::uint64_t length, std::uint64_t* handle);

std::uint32_t bray_temporal_zone_local(std::uint64_t* handle);

std::uint32_t bray_temporal_zone_name(
    std::uint64_t handle,
    std::uint8_t* destination,
    std::uint64_t capacity,
    std::uint64_t* written_or_required
);

std::uint32_t bray_temporal_observe(
    std::uint64_t zone,
    std::int64_t seconds,
    BrayTemporalObservation* observation,
    std::uint8_t* abbreviation,
    std::uint64_t capacity,
    std::uint64_t* written_or_required
);

std::uint32_t bray_temporal_resolve(
    std::uint64_t zone,
    std::int64_t local_seconds,
    BrayTemporalResolution* resolution
);
}

#endif
