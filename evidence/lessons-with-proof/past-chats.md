# Every hit on past chats, looked at one by one

26 December 2026: 44 chats of the owner, 4,851 shell commands, none of them given these lessons. The hooks' own code
(`asked.ts`, `shell.ts`) ran over the transcripts; the times come from the transcripts too, so they include waiting for
a permission, which the real hook leaves out. No text of the chats is kept here.

## First: without a look at what the person asked for

504 hits in 83 turns of the person (283 waits, 221 long outputs), each read next to the message before it.
**One was innocent**: the person had written "Run 'cat a.txt' with Bash once", and that file has 33,000 characters.
So the hooks were changed: whatever the person may have asked for is not counted.

## Then: as it is now

| Lesson | Hits | May have been asked for, not counted | Counted | Innocent among the counted |
|---|---|---|---|---|
| Two minutes in the background | 284 | 264 | 20 | 0 |
| 16,000 characters | 221 | 212 | 9 | 0 |
| Hidden failure | 167 | 158 | 9 | 0 |

- The 20 waits: test suites, builds and trials with a limit of their own above two minutes; one is an installation that
  ran for five minutes. Nobody had spoken of time or waiting.
- The 9 outputs: source files read in one go, 16,159 to 25,788 characters; all could be read in parts.
- The 9 hidden failures: `cargo build`, `test`, `check` or `clippy` whose text ends in `tail` or `head`. Before, 172 more were
  hits because they ended in `grep`. Its own answer can report a failure (`cargo test | grep -q ok || echo FAIL`), so none of
  them counts any more, although some did hide one: a build into `grep`, then a copy of the program, built or not.
- Commits without a reason, over the whole history of three repositories (340 commits): 5, all in one repository, with
  27 to 1,139 changed lines and only a first line. Whether an agent or a person wrote them is not known here; the real
  hook also needs the words of the commit in the agent's own command.

The numbers of the two tables differ by one wait: the second replay came later and holds the chat in which this was made.

The replay does not know which memories a chat was shown; the real hook looks at those as well and so counts fewer. The
price of all this is that more than nine of ten slips in these chats are missed.
