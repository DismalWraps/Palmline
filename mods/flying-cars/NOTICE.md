# flying-cars (built-in mod of Palmline)

GPL-3.0-or-later (LICENSE), as a whole: it links Palmline's SDK.

Ported from **FlyingCars** by iMex6K, <https://github.com/iMex6K>:
the flight model, its numbers and the take-off and landing rules are those of its
`scripts/FlyingCars.luau`, written again in Rust. Its phone contact, music and
screen effect are left out. Its licence:

```
MIT License

Copyright (c) 2026 iMex6K

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

The script commands' hashes and handlers of build 1.0.2.1 come from VISE by
letilav0 (<https://github.com/letilav0/VISE>, MIT,
`profiles/natives.1.0.2.1.json`), each read again from the executable
(`crates/palmline-game/src/commands.rs`).
