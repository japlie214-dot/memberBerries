# Third-party software in memb

`memb.exe` is built from open-source Rust packages; `Cargo.lock` in the [source](https://github.com/japlie214-dot/memberBerries) names each one and its version, and every package carries its own licence.

One asks for credit wherever it is shipped:

- **Kingfisher** by MongoDB, <https://github.com/mongodb/kingfisher>: the secret scanner that masks credentials in conversations. The scanner is under the Apache License 2.0. Its built-in rules are under Apache-2.0, MIT and [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/), and include rules from [Betterleaks](https://github.com/betterleaks/betterleaks) (MIT). memb ships the rules unchanged.
