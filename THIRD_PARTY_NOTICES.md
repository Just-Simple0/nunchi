# Third-party notices

nunchi includes code ported from the projects below. Each ported file names its source
in its header.

## oheasy

- Source: https://github.com/fivetaku/oheasy, commit `90356628`
- Used in `crates/providers/src/pickle/`:
  - `api.rs`: app header profile, paths, error codes (from `rust/src/api.rs`, `skills/oheasy/references/protocol.md`)
  - `session.rs`, `login.rs`: rotating refresh and login flow (from `rust/src/api.rs`)
  - `keychain.rs`: `/usr/bin/security -i` usage (from `rust/src/store.rs`)
  - `text.rs`: `sanitize`, `scrub`, `scrub_tokens`, `clean` (from `rust/src/secret.rs`, `rust/src/core.rs`)
  - `room.rs`, `turn.rs`: room discovery, delta cursor, `normalize`, `still_working`, card expiry (from `rust/src/core.rs`)
  - `kakao.rs`, `handler.rs`: Kakao PKCE login and redirect scheme handler swap (from `rust/src/api.rs`, `rust/src/handler.rs`)

- Source: https://github.com/fivetaku/oheasy, commit `4017930` (v0.7.1)
- Used in `crates/providers/src/muse/`:
  - `auth.rs`: HTTP authentication, headers, wake and pasted cookie parsing (from `rust/src/muse/auth.rs`, `rust/src/cookies.rs` `parse_pasted`)
  - `session.rs`, `session/connection.rs`, `rpc.rs`: token renewal, VM key pinning and retry policy (from `rust/src/muse_cli.rs`)
  - `chat.rs`, `approvals.rs`: history, send, reply classification, workspace URIs and approval display (from `rust/src/muse_cli.rs`)
  - `mod.rs`: errors, routes and segment encoding (from `rust/src/muse/mod.rs`)
  - `noise.rs`: Noise XX initiator and transport (from `rust/src/muse/noise.rs`)
  - `wire.rs`: protobuf fields, chunking and reassembly (from `rust/src/muse/wire.rs`)
  - `gateway.rs`, `gateway/rpc.rs`: WebSocket upgrade, pin check and RPC (from `rust/src/muse/gateway.rs`)
  - `testing.rs`, `tests.rs`, `gateway/tests.rs`: loopback responder and protocol tests (from `rust/src/muse/{gateway,noise,wire}.rs`)

```
MIT License

Copyright (c) 2026 fivetaku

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

## openpickle (facts only)

- Source: https://github.com/junhoyeo/openpickle (MIT)
- oheasy took these facts from openpickle, and nunchi uses them through oheasy: the Pickle
  iOS client header profile and API paths, and the Pickle app's public Kakao native app key
  and `KA` header. No openpickle code is copied.

## dots-bridge

- 출처: https://github.com/uezo/dots-bridge, 커밋 `46010a7` (MIT)
- Dots의 실행 의존성이야. 별도 프로세스로 실행하고 코드는 저장소에 옮겨 넣지 않아(벤더링 안 함).

## htmx

- Source: https://github.com/bigskysoftware/htmx, npm `htmx.org` 2.0.11 (0BSD)
- Vendored unmodified as `crates/web/src/assets/htmx.min.js` (`dist/htmx.min.js`,
  SHA-256 `d6fdc75f204e6bdefa99b69bf1e6d4ac69b8a364f77929f45c13476b4000f717`).

```
Zero-Clause BSD

Permission to use, copy, modify, and/or distribute this software for
any purpose with or without fee is hereby granted.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL
WARRANTIES WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES
OF MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE
FOR ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY
DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN
AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT
OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
```

## Not used

- puyokura/pickle-cli is AGPL-licensed. nunchi copies none of its code.
