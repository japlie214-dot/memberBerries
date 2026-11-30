# Hybrid fusion sweep (T039)

EmbeddingGemma 2 q4, 256-wide i8, vector floor 0.60, seeds = top 10; metrics over questions with a gold note.

## Corpus A: 30 flat notes, 30 questions

| method | recall@1 | recall@3 | recall@5 | MRR@10 |
|---|---|---|---|---|
| lexical only, before (token overlap) | 0.400 | 0.467 | 0.633 | 0.478 |
| lexical only, now (IDF, no filler words) | 0.267 | 0.567 | 0.733 | 0.474 |
| vectors only (floor 0.60) | 0.767 | 0.967 | 0.967 | 0.854 |
| hybrid before T039 (old lexical + plain RRF) | 0.667 | 0.867 | 0.900 | 0.771 |
| hybrid, default parameters | 0.800 | 0.967 | 0.967 | 0.871 |

## Corpus B: 138 graph notes (topic, knowledge, claim), 120 questions + 15 off-topic

| method | recall@1 | recall@3 | recall@5 | MRR@10 |
|---|---|---|---|---|
| lexical only, before (token overlap) | 0.025 | 0.058 | 0.108 | 0.060 |
| lexical only, now (IDF, no filler words) | 0.017 | 0.092 | 0.167 | 0.086 |
| vectors only (floor 0.60) | 0.483 | 0.617 | 0.708 | 0.577 |
| hybrid before T039 (old lexical + plain RRF) | 0.083 | 0.450 | 0.583 | 0.287 |
| hybrid, default parameters | 0.483 | 0.617 | 0.708 | 0.577 |

## Keyword-style questions on corpus B (130 questions: title + the two rarest description words)

| method | recall@1 | recall@3 | recall@5 | MRR@10 |
|---|---|---|---|---|
| lexical only (IDF) | 1.000 | 1.000 | 1.000 | 1.000 |
| vectors only | 1.000 | 1.000 | 1.000 | 1.000 |
| hybrid, default parameters | 1.000 | 1.000 | 1.000 | 1.000 |
| hybrid, no lexical gate | 1.000 | 1.000 | 1.000 | 1.000 |

## Keyword-style questions on corpus B (130 questions: the two rarest description words only)

| method | recall@1 | recall@3 | recall@5 | MRR@10 |
|---|---|---|---|---|
| lexical only (IDF) | 1.000 | 1.000 | 1.000 | 1.000 |
| vectors only | 0.562 | 0.754 | 0.854 | 0.672 |
| hybrid, default parameters | 1.000 | 1.000 | 1.000 | 1.000 |
| hybrid, no lexical gate | 1.000 | 1.000 | 1.000 | 1.000 |

## Keyword-style questions on corpus B (130 questions: one rare word inside filler)

| method | recall@1 | recall@3 | recall@5 | MRR@10 |
|---|---|---|---|---|
| lexical only (IDF) | 1.000 | 1.000 | 1.000 | 1.000 |
| vectors only | 0.331 | 0.477 | 0.523 | 0.416 |
| hybrid, default parameters | 0.331 | 0.477 | 0.523 | 0.416 |
| hybrid, no lexical gate | 0.792 | 0.923 | 0.962 | 0.861 |

## Vector-only at other floors (recall@1 / recall@5 / MRR)

| floor | A | B |
|---|---|---|
| -1 | 0.767 / 0.967 / 0.854 | 0.483 / 0.708 / 0.577 |
| 0.25 | 0.767 / 0.967 / 0.854 | 0.483 / 0.708 / 0.577 |
| 0.4 | 0.767 / 0.967 / 0.854 | 0.483 / 0.708 / 0.577 |
| 0.5 | 0.767 / 0.967 / 0.854 | 0.483 / 0.708 / 0.577 |
| 0.6 | 0.767 / 0.967 / 0.854 | 0.483 / 0.708 / 0.577 |
