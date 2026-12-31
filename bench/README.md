# Measure transcription on your own recordings

The numbers in this repository come from short, openly licensed clips of read speech. Only real Hinglish meetings can
show how good the transcripts are for you. Everything runs on this computer and in a temporary data directory, which
is deleted afterwards. Your meetings are not touched.

1. Take recordings of people who agreed to it. One to five minutes each is enough; ten recordings beat one long one.
   Put them in `bench/data/`, which Git ignores. Never commit them.
2. Next to each recording write down exactly what is said, as UTF-8 text with the same name:
   `call1.wav` and `call1.txt`. Hindi in Devanagari, English words in Latin script, numbers as words.
   Do not start from the program's own transcript, or its mistakes will count as correct.
3. Add a few recordings without speech (typing, a fan, music on hold) and no `.txt`. Every word written for them counts.
4. Build, fetch the models once, close programs that use the GPU, and run:

```
scripts/fetch-sherpa.sh
cargo build --release -p ew-worker -p ew-planner -p earwitness-cli --features ew-worker/vulkan
target/release/earwitness-cli models pull
python3 bench/bench.py bench/data --bin target/release --models ~/.local/share/earwitness/models
```

Useful options: `--language hindi`, `--track mic`, `--gpu NAME` if there is more than one, and `--texts` to see both
texts. That prints what was said, so mind where the output goes.

## Reading the result

- `wer`: words wrong, missing or added per 100 spoken. `wer_neutral`: the same when "दिवाली", "diwali" and "divaali"
  count as one word. A large gap means the words are right and only the script or spelling differs.
- `script_flags`: segments that sound Hindi but came out without Devanagari. They may be translated, or only English.
- `words_on_silence` should be 0.
- `rtf`: processing time per time of sound, with loading. Below 0.5 is the goal. Short recordings look worse, because
  the model always works on 30 s at once.
- `peak_gpu_mib` counts all programs. It and `peak_cpu_c` are read every half second.

Texts are compared per recording. Two people talking at once, or in another order than in your text, count as errors.
