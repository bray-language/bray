#include "bray_temporal.h"

#include "date/tz.h"

#include <algorithm>
#include <chrono>
#include <cstdint>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <memory>
#include <limits>
#include <mutex>
#include <stdexcept>
#include <string>

#ifdef _WIN32
#include <process.h>
#else
#include <unistd.h>
#endif

#include "bray_tzdata.inc"

namespace
{

constexpr std::uint32_t success = 0;
constexpr std::uint32_t unavailable = 1;
constexpr std::uint32_t invalid_value = 2;
constexpr std::uint32_t unknown_zone = 3;
constexpr std::uint32_t insufficient_buffer = 6;
constexpr std::uint32_t provider_failure = 7;

std::once_flag database_once;

std::uint64_t process_identity()
{
#ifdef _WIN32
    return static_cast<std::uint64_t>(_getpid());
#else
    return static_cast<std::uint64_t>(getpid());
#endif
}

std::filesystem::path create_database_directory()
{
    const auto root = std::filesystem::temp_directory_path();
    const auto seed = std::chrono::steady_clock::now().time_since_epoch().count();

    for (std::uint64_t attempt = 0; attempt != 64; ++attempt)
    {
        const auto name = std::string{"bray-tzdata-2026c-"} + std::to_string(process_identity()) + "-" +
            std::to_string(seed) + "-" + std::to_string(attempt);
        const auto path = root / name;

        if (std::filesystem::create_directory(path))
            return path;
    }

    throw std::runtime_error("could not create private timezone database directory");
}

void initialize_database()
{
    std::call_once(
        database_once,
        []
        {
            const auto directory = create_database_directory();

            try
            {
                for (const auto& file : BRAY_TZDATA_FILES)
                {
                    const auto path = directory / file.name;
                    std::ofstream output{path, std::ios::binary | std::ios::trunc};

                    output.write(reinterpret_cast<const char*>(file.bytes), static_cast<std::streamsize>(file.length));

                    if (!output)
                        throw std::runtime_error("could not materialize embedded timezone data");
                }

                date::set_install(directory.string());
                static_cast<void>(date::get_tzdb());
            }
            catch (...)
            {
                std::error_code ignored;
                std::filesystem::remove_all(directory, ignored);
                throw;
            }

            std::error_code ignored;
            std::filesystem::remove_all(directory, ignored);
        }
    );
}

// The database is loaded once and never replaced, so its zones keep their addresses until the process ends.
std::uint64_t zone_handle(const date::time_zone* value)
{
    return static_cast<std::uint64_t>(reinterpret_cast<std::uintptr_t>(value));
}

const date::time_zone* zone(std::uint64_t handle)
{
    return reinterpret_cast<const date::time_zone*>(static_cast<std::uintptr_t>(handle));
}

constexpr std::int64_t seconds_of_year_start(int year)
{
    return std::int64_t{86400} * date::sys_days{date::year{year} / 1 / 1}.time_since_epoch().count();
}

// Returns a time that has the same clock rule and lies in the years for which the database gives right answers. The
// calendar repeats every 400 years. No zone has changed its clocks before 1600, and from 2800 on the rules of every
// year are the same.
std::int64_t equivalent_time(std::int64_t seconds)
{
    constexpr auto first = seconds_of_year_start(1600);
    constexpr auto last = seconds_of_year_start(2800);
    constexpr auto cycle = seconds_of_year_start(2000) - first;

    if (seconds < first)
        return first + (seconds - first) % cycle;

    if (seconds > last)
        return last + (seconds - last) % cycle;

    return seconds;
}

std::uint32_t copy_text(
    const std::string& value,
    std::uint8_t* destination,
    std::uint64_t capacity,
    std::uint64_t* written_or_required
)
{
    const auto required = static_cast<std::uint64_t>(value.size());
    *written_or_required = required;

    if (capacity < required)
        return insufficient_buffer;

    std::copy(value.begin(), value.end(), destination);

    return success;
}

}

extern "C" std::uint32_t bray_temporal_zone_load(const std::uint8_t* name, std::uint64_t length, std::uint64_t* handle)
{
    if (length > std::numeric_limits<std::size_t>::max())
        return invalid_value;

    try
    {
        initialize_database();
    }
    catch (...)
    {
        return provider_failure;
    }

    try
    {
        const std::string text{reinterpret_cast<const char*>(name), static_cast<std::size_t>(length)};

        *handle = zone_handle(date::locate_zone(text));

        return success;
    }
    catch (const std::runtime_error&)
    {
        return unknown_zone;
    }
    catch (...)
    {
        return provider_failure;
    }
}

namespace
{
// Returns the TZ override, or an empty name when TZ is unset. The Windows C runtime deprecates
// getenv in favor of _dupenv_s, which other C libraries lack.
std::string zone_override()
{
#ifdef _WIN32
    char* value = nullptr;
    std::size_t length = 0;

    if (_dupenv_s(&value, &length, "TZ") != 0 || value == nullptr)
        return {};

    const std::unique_ptr<char, decltype(&std::free)> owned(value, &std::free);

    return std::string(owned.get());
#else
    const char* value = std::getenv("TZ");

    return value == nullptr ? std::string() : std::string(value);
#endif
}
}

extern "C" std::uint32_t bray_temporal_zone_local(std::uint64_t* handle)
{
    try
    {
        initialize_database();

        const auto name = zone_override();

        *handle = zone_handle(name.empty() ? date::current_zone() : date::locate_zone(name));

        return success;
    }
    catch (...)
    {
        return unavailable;
    }
}

extern "C" std::uint32_t bray_temporal_zone_name(
    std::uint64_t handle,
    std::uint8_t* destination,
    std::uint64_t capacity,
    std::uint64_t* written_or_required
)
{
    try
    {
        return copy_text(zone(handle)->name(), destination, capacity, written_or_required);
    }
    catch (...)
    {
        return provider_failure;
    }
}

extern "C" std::uint32_t bray_temporal_observe(
    std::uint64_t zone_handle,
    std::int64_t seconds,
    BrayTemporalObservation* observation,
    std::uint8_t* abbreviation,
    std::uint64_t capacity,
    std::uint64_t* written_or_required
)
{
    try
    {
        const auto info =
            zone(zone_handle)->get_info(date::sys_seconds{std::chrono::seconds{equivalent_time(seconds)}});

        *observation = {
            static_cast<std::int32_t>(info.offset.count()),
            info.save == std::chrono::minutes{0} ? 0U : 1U,
        };

        return copy_text(info.abbrev, abbreviation, capacity, written_or_required);
    }
    catch (...)
    {
        return provider_failure;
    }
}

extern "C" std::uint32_t bray_temporal_resolve(
    std::uint64_t zone_handle,
    std::int64_t local_seconds,
    BrayTemporalResolution* resolution
)
{
    try
    {
        const auto equivalent = equivalent_time(local_seconds);
        const auto info = zone(zone_handle)->get_info(date::local_seconds{std::chrono::seconds{equivalent}});

        if (info.result == date::local_info::nonexistent)
        {
            const auto change = local_seconds - equivalent + info.second.begin.time_since_epoch().count();

            *resolution = {2, 0, change, change};

            return success;
        }

        const auto first = local_seconds - info.first.offset.count();

        if (info.result == date::local_info::ambiguous)
            *resolution = {1, 0, first, local_seconds - info.second.offset.count()};
        else
            *resolution = {0, 0, first, first};

        return success;
    }
    catch (...)
    {
        return provider_failure;
    }
}
