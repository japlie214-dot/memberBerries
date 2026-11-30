# T040: a prompt-submit hook never loads the embedding model in its own process (2026-11-30, memb 0.17.1)

Ticket claim: hooks spent 3 to 6 s loading the in-process embedding model on every prompt.

## Status of the claim

True before 0.13.0, fixed since then by the shared embedding service (T042, T043, T044): `memb hook` sets
`MEMB_EMBED_SERVICE_START=kick`, so a hook asks the per-user service for the query vector with a 2 s deadline,
starts the service for next time when it is not running, and answers from lexical search when the service does not answer in
time. The hook process never loads the model (`memb_rag::search` goes through `service_embed`; the in-process
path is used only with `MEMB_EMBED_SERVICE=0` or inside the service itself). No product change was needed for T040; this
ticket adds the missing proof as a test.

## Measurement (`hook_latency.rs`, release build, 4-bit EmbeddingGemma 2, 12 cores, own data directory and own service)

Run: `MEMB_BENCH_GEMMA_DIR=<model dir> cargo test --release -p memb --test hook_latency -- --ignored --nocapture`.
A 3-note store; each call is the real `memb hook prompt-submit --cli cc` subprocess with a 170-character prompt that shares
words with one note, a different session each time.

| hook | time | injected the lexically matching note |
|---|---|---|
| 1: no service running (starts it for next time) | 0.23 s | yes |
| 2: service up, model still loading | 2.25 s (the 2 s deadline, then lexical) | yes |
| 3: service up, model loaded | 0.37 s | yes |
| 4: model loaded, right after | 0.39 s | yes |

An in-process model load takes about 2.5 s (first embedding 2.5 s in `evidence/t037-embedding-memory.md`) and would repeat on
every hook; here the cold hooks are 0.23 s and 2.25 s and the warm ones 0.4 s. The worst case is bounded by the deadline, well
inside a hook timeout of 10 s. Hook 2 shows that waiting is bounded, not absent: the one hook that arrives while the service is
loading pays up to 2 s once.

An earlier manual probe on the same build (own store, no matching notes) gave 0.23 s, 2.21 s and 0.37 s for the same sequence.

## T1 checkpoint (acceptance)

- Hook retrieval with the model installed: 0.23 / 2.25 / 0.37 / 0.39 s, each within the hook timeout; each returned the lexical hit.
- The test fails if any hook takes 3.5 s or more, or returns no lexical hit.
- `cargo test --workspace --locked --offline`: see the ticket proof.

## Limits

One machine and model; the 2 s case is the deadline by design (T043). The test needs an installed model and is ignored by default.

Where a hook can still load the model itself: with `MEMB_EMBED_SERVICE=0` (the user turned the service off); when the hook cannot find its own executable path (`current_exe()` fails, so no service is configured); and on any platform other than Windows, where the service client is not compiled (memb targets Windows x64 only). "Never loads the model in its own process" holds for a normal Windows install.
