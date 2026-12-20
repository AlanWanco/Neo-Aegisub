// Copyright (c) 2026, Aegisub contributors
//
// Permission to use, copy, modify, and distribute this software for any
// purpose with or without fee is hereby granted, provided that the above
// copyright notice and this permission notice appear in all copies.
//
// THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
// WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
// MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
// ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
// WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
// ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
// OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

#include "libaegisub/audio/provider_rate.h"

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <vector>

namespace agi {
PlaybackAudioProvider::PlaybackAudioProvider(AudioProvider const *source, double rate)
: source(source), rate(rate)
{
	if (!source || !std::isfinite(rate) || rate < 0.5 || rate > 2.0)
		throw InternalError("Playback rate must be between 0.5 and 2.0");
	if (source->GetBytesPerSample() != 2 || source->AreSamplesFloat() || source->GetChannels() != 1)
		throw InternalError("Playback rate requires converted 16-bit mono audio");

	channels = 1;
	bytes_per_sample = 2;
	sample_rate = source->GetSampleRate();
	num_samples = SourceToPlayback(source->GetNumSamples());
	decoded_samples = SourceToPlayback(source->GetDecodedSamples());
	Reset();
}

void PlaybackAudioProvider::Reset() const {
	processor.clear();
	processor.setChannels(1);
	processor.setSampleRate(static_cast<uint>(sample_rate));
	processor.setTempo(1.0 / rate);
	cache.clear();
	cache_start = 0;
	source_position = 0;
	flushed = false;
}

void PlaybackAudioProvider::ProcessUntil(int64_t end) const {
	constexpr int64_t block_size = 4096;
	std::vector<int16_t> input(block_size);
	std::vector<int16_t> output(block_size);

	while (cache_start + static_cast<int64_t>(cache.size()) < end && !flushed) {
		if (source_position < source->GetNumSamples()) {
			const auto count = std::min(block_size, source->GetNumSamples() - source_position);
			source->GetAudio(input.data(), source_position, count);
			processor.putSamples(input.data(), static_cast<uint>(count));
			source_position += count;
		} else {
			processor.flush();
			flushed = true;
		}

		for (uint available = processor.numSamples(); available > 0; available = processor.numSamples()) {
			const auto count = std::min<uint>(available, static_cast<uint>(output.size()));
			const auto received = processor.receiveSamples(output.data(), count);
			cache.insert(cache.end(), output.begin(), output.begin() + received);
		}
	}
}

int64_t PlaybackAudioProvider::SourceToPlayback(int64_t sample) const {
	return static_cast<int64_t>(std::ceil(sample / rate));
}

int64_t PlaybackAudioProvider::PlaybackToSource(int64_t sample) const {
	return static_cast<int64_t>(std::llround(sample * rate));
}

void PlaybackAudioProvider::FillBuffer(void *buf, int64_t start, int64_t count) const {
	if (rate == 1.0) {
		source->GetAudio(buf, start, count);
		return;
	}

	std::lock_guard lock(mutex);
	if (start < cache_start) Reset();
	ProcessUntil(start + count);

	auto output = static_cast<int16_t *>(buf);
	for (int64_t i = 0; i < count; ++i) {
		const auto index = start + i - cache_start;
		output[i] = index >= 0 && index < static_cast<int64_t>(cache.size()) ? cache[index] : 0;
	}

	const auto history = static_cast<int64_t>(sample_rate) * 2;
	const auto discard = std::min<int64_t>(start - cache_start - history, cache.size());
	for (int64_t i = 0; i < discard; ++i) cache.pop_front();
	if (discard > 0) cache_start += discard;
}
}
