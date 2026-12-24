# Slack 경로 설계 (P6)

상태: 설계 (2026-12-24). 비서별 사전 확인은 Dots만 끝났어.

## 1. 사전 확인 결과
| 비서 | Slack에서 부르면 답하나 | 봇이 불러도 답하나 | 근거 |
|---|---|---|---|
| Dots | 답해(20초 안) | 주인이 한 번 시킨 뒤에만 답해(15초) | 2026-12-24 실계정 시험 |
| Muse, Pickle | 미확인. Slack을 읽고 쓰는 연결은 있어 | 미확인 | 공개 자료 |
| Duet | 미확인 | 미확인 | - |

- 기본 상태의 Dots는 nunchi 봇의 멘션에 답하지 않았어. 주인이 채널에서 "nunchi 봇의 멘션에도 답해 줘"라고 시키자 답했어.
- 답 끝에 완료 표시를 붙여 달라고 하면, 중간 메시지에는 없고 최종 답에만 붙었어.
- 그래서 네 이름으로 글을 쓰는 사용자 토큰은 쓰지 않아. 봇 토큰만 써.

## 2. 구조
- `crates/providers/src/slack/`에 비서 이름을 모르는 어댑터 하나를 둬. 비서마다 다른 건 설정의 사용자 ID뿐이야.
- `lib.rs`의 `build`에서 `("dots", Transport::Slack)`만 등록해. 나머지는 확인하기 전까지 지금처럼 설정 오류로 거절해.
- capability: `delivery=poll`, `wakeable=true`, `transport=slack`, `files=false`, `approvals=false`.
- 공개 주소와 사이드카가 필요 없어. 데몬이 Slack Web API에 요청만 보내.

```toml
[agents.dots]
transport = "slack"
slack_channel = "C..."      # 전용 채널 ID
slack_user = "U..."         # dot의 Slack 사용자 ID
# 선택: poll_interval_secs(5), quiet_secs(120), max_wait_secs(3600)
```

## 3. 작업 흐름
1. 작업마다 채널에 새 메시지를 하나 보내. 내용은 dot 멘션, 작업 본문, "최종 답의 마지막 줄에 `[nunchi:done <임의 값>]`을 붙여 줘"라는 안내야. Slack이 받으면 `delivered`를 남겨.
2. 그 스레드만 `conversations.replies`로 확인해. 설정한 `slack_user`가 쓴 답만 받고 다른 사람이나 봇의 답은 무시해.
3. 완료 표시가 없는 답은 `progress`, 이 작업의 표시가 있는 답은 표시를 떼고 `reply`로 기록해.
4. 표시 없이 `quiet_secs` 동안 새 답이 없으면 마지막 답을 `reply`로 처리해. 답이 하나도 없으면 `max_wait_secs` 뒤에 실패로 끝내.

- 보내기가 끊기거나 시간 초과되면 자동으로 다시 보내지 않아. 이미 전달됐을 수 있어서 Slack을 확인하라고 알려 줘.
- 읽기는 429의 `Retry-After`를 지켜서 다시 시도해.
- 본문의 `&`, `<`, `>`는 이스케이프해. 맡긴 글 안의 `<!channel>`이나 다른 멘션이 실제로 울리지 않게 하려는 거야. 받은 답은 반대로 풀어.

## 4. 토큰
- 봇 토큰(`xoxb-`)만 받아. Keychain(service `nunchi`, account `slack-bot`, 홈별 접미사)에만 저장해.
- `nunchi login dots`에서 숨김 입력으로 받고 `auth.test`로 확인한 뒤 저장해. `nunchi logout dots`는 로컬 항목만 지워.
- 권한은 `chat:write`와 채널 읽기 하나(`channels:history`, 비공개 채널이면 `groups:history`)면 돼. 시험용 `users:read`와 `channels:read`는 빼.

## 5. 위험
- 주인이 허락한 뒤에는 dot이 nunchi 봇의 멘션을 주인의 요청으로 봐. 봇 토큰이 새면 다른 사람이 dot에게 일을 시킬 수 있어. 의심되면 Slack 앱에서 토큰을 폐기하고, dot에게 봇 멘션에 답하지 말라고 해.
- 맡긴 내용과 답이 Slack에 남고 채널 구성원이 볼 수 있어. 혼자 쓰는 전용 비공개 채널을 권해.
- 결제·발송 같은 승인은 지금처럼 ChatGPT에서 직접 해. nunchi는 승인 대기를 알아채지 못해서 그동안 `working`으로 보여.
- 받은 답은 다른 경로와 똑같이 신뢰할 수 없는 데이터로 다뤄.

## 6. 경로 바꾸기
- `transport`를 `slack`으로 바꾸고 데몬을 다시 시작하면 돼. `official`로 되돌리는 것도 같아.
- `nunchi service`로 Dots 브리지를 띄워 뒀다면 slack 경로에는 브리지가 필요 없어. Funnel을 닫고 `uninstall`한 뒤 dots를 빼고 다시 설치해.

## 7. 완료 기준
- 가짜 Slack 서버로 전송, 진행과 최종 답, 다른 사용자의 답 무시, 멘션 이스케이프, 429, 토큰 오류, 시간 초과를 테스트해.
- 임시 홈에서 실제 Dots와 CLI·MCP 왕복을 확인하고 원장에 기록돼.
- 긴 답이 여러 메시지로 나뉘는지 실계정으로 확인하고, 나뉘면 합쳐서 기록해.
