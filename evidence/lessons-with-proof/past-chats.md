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
| Two minutes in the background | 284 | 257 | 27 | 0 |
| 16,000 characters | 221 | 190 | 31 | 0 |
| Hidden failure | 339 | 298 | 41 | 0 |

- The 27 waits: test suites, builds and trials with a limit of their own above two minutes; nobody had spoken of waiting.
- The 31 outputs: source files and logs read in one go, 16,159 to 28,929 characters; all could be read in parts.
- The 41 hidden failures: `cargo build`, `test`, `check` or `clippy` into `grep` or `tail`. In more than ten of them the next
  step copied the program that had just been built, so a failed build would have shipped the old one unnoticed.
- Commits without a reason, over the whole history of three repositories (340 commits): 5, all in one repository, with
  27 to 1,139 changed lines and only a first line. Whether an agent or a person wrote them is not known here; the real
  hook also needs the words of the commit in the agent's own command.

The replay does not know which memories a chat was shown; the real hook looks at those as well and so counts fewer. The
price of all this is that about nine of ten slips in these chats are missed: they are chats about programs like memb, full of words such as "output" and "background".
