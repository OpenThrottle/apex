# Speech spike

A throwaway harness from the on-device dictation plan (OT `01a22f57-996f-71ed-a769-1434bc920613`).
It transcribes a fixed set of synthetic OT-style utterances so engines can be compared on the same
audio. The daemon-side bake-off (OT `01a22f57-9975-7f50-a704-7f2aaa458d4c`) reuses the set.

- `utterances.tsv`: the ~20 utterances and their expected text (`id<TAB>text`).
- `render.sh [voice ...]`: renders them to 16 kHz mono WAV with `say` into `audio/<voice>/` (gitignored).
- `Sources/SpeechSpike`: transcribes them and prints WER and latency.

```bash
./render.sh
swift build -c release
.build/release/SpeechSpike --engine analyzer [--context] [voice ...] > results/analyzer.tsv
```

`--engine analyzer` is `SpeechAnalyzer` + `SpeechTranscriber` (macOS 26) and needs no permission for
file input. `--engine sf` is `SFSpeechRecognizer` with `requiresOnDeviceRecognition`. It needs speech
recognition permission, which TCC only grants to a bundled app, so run it as one and click Allow once:

```bash
mkdir -p .build/SpeechSpike.app/Contents/MacOS
cp Info.plist .build/SpeechSpike.app/Contents/
/usr/libexec/PlistBuddy -c "Add :CFBundleExecutable string SpeechSpike" .build/SpeechSpike.app/Contents/Info.plist
cp .build/release/SpeechSpike .build/SpeechSpike.app/Contents/MacOS/
codesign -s - --force .build/SpeechSpike.app
open -W -n --env SPIKE_DIR="$PWD" --stdout "$PWD/results/sf.tsv" --stderr "$PWD/results/sf.log" \
  .build/SpeechSpike.app --args --engine sf
```

WER is word-level edit distance after lower-casing and stripping punctuation, so `3` for "three"
counts as an error. The numbers and the go/no-go are in the spike task's summary in OT.
