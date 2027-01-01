# Slack 경로 (P6)

상태: 구현 (2026-12-24). 실계정에서 Dots의 CLI·MCP 왕복과 Muse·Pickle·Duet의 CLI 왕복을 확인했어.

## 1. 사전 확인 결과
| 비서 | nunchi 봇의 글에 답하나 | 부르는 법 | 답의 `user` | 답에 붙는 앱 정보 |
|---|---|---|---|---|
| Dots | 주인이 한 번 시킨 뒤에 답해(15초) | 멘션 | dot의 사용자 ID | `app_id`, `bot_id` |
| Muse | 채널을 스스로 확인하다 답해(사람 손 없이 128초. 스스로는 2분마다 확인한대) | 이름을 글자로 | 주인의 사용자 ID | `app_id`(`bot_id` 없음) |
| Pickle | 채널을 스스로 확인하다 답해(266초. 스스로는 5분마다 확인한대) | 이름을 글자로 | 주인의 사용자 ID | `app_id`, `bot_id` |
| Duet | 매시 21분에 스스로 확인하다 답해(그 시험에서는 7분 뒤) | 이름(`Claude`)을 글자로 | 주인의 사용자 ID | `app_id`(`bot_id` 없음) |

(2026-12-24 실계정 시험. Muse의 첫 시험 258초와 Duet의 첫 시험에는 주인이 허용 버튼을 한 번 누른 시간이 들어 있어.)

- **채널을 같이 쓰면 안 돼:** 한 채널에서 dot만 멘션한 작업에 Muse도 같은 스레드에서 이 작업의 완료 표시까지 붙여 답했어. 글에 Muse 이름은 없었어.
  nunchi는 `app_id`가 달라서 그 답을 무시했지만, 예약이나 결제였다면 두 비서가 모두 실행했을 수 있어. 그래서 비서마다 전용 채널을 써.

- **추천:** Muse·Pickle·Duet은 지금 쓰는 경로가 Slack보다 느리지 않으니 Slack은 그 경로가 막혔을 때 예비로 써. Dots는 브리지와 공개 주소가 필요 없어지는 게 장점이야.
- Duet은 답 앞에 `Claude:`를 붙이기도 해. 답의 일부로 보고 떼지 않아.

- 기본 상태의 Dots는 nunchi 봇의 멘션에 답하지 않았어. 주인이 채널에서 "nunchi 봇의 멘션에도 답해 줘"라고 시키자 답했어.
- 답 끝에 완료 표시를 붙여 달라고 하면, 중간 메시지에는 없고 최종 답에만 붙었어.
- 표시를 마지막 줄에 따로 써 달라고 해도 Slack의 `text`에는 `2¹⁶ = 65,536  [표시]`처럼 공백 두 칸 뒤에 붙어서 왔어. 문단 사이 줄바꿈도 공백 두 칸으로 왔어.
- 주인이 직접 친 글에는 `client_msg_id`가 있고 `app_id`가 없어. 그래서 비서는 `user`와 `app_id`가 둘 다 맞는지로 알아봐.
- Muse와 Duet의 답 끝에는 Slack이 `*다음을 사용하여 보냄* Muse` 같은 꼬리말을 붙여. `text`의 HTML 엔티티는 한 번 이스케이프돼 있어.
- `blocks`의 글자는 이스케이프 없이 와(`a < b && b > c` 그대로). Dots는 `rich_text` 블록에 `\n`을 넣어 보내서 줄바꿈도 남아.
  dot이 `&amp;`라는 글자를 스스로 `&`로 바꿔 쓴 적이 있어. nunchi가 바꾼 게 아니야.
- 네 이름으로 글을 쓰는 사용자 토큰은 쓰지 않아. 봇 토큰만 써.

## 2. 구조
- `crates/providers/src/slack/`에 비서 이름을 모르는 어댑터 하나를 둬. 비서마다 다른 건 설정의 사용자 ID, 앱 ID, 부르는 말뿐이야.
- `lib.rs`의 `build`에서 `("dots" | "muse" | "pickle" | "duet", Transport::Slack)`를 등록해. 비서를 더할 때는 이 match 팔에 이름을 추가해.
- capability: `delivery=poll`, `transport=slack`, `files=false`, `approvals=false`. `wakeable`은 멘션으로 부르면 `true`, `slack_call`을 쓰면 `false`야(비서가 자기 일정에 맞춰 확인하니까).
- 공개 주소와 사이드카가 필요 없어. 데몬이 Slack Web API에 요청만 보내.

```toml
[agents.dots]
transport = "slack"
slack_channel = "C...1"     # dots만 쓰는 채널 ID (C나 G로 시작)
slack_user = "U..."         # 답의 user. dot은 dot의 ID, Muse·Pickle·Duet은 네 ID (U나 W로 시작)
slack_app = "A..."          # 답을 쓴 앱의 ID (app_id)
# 선택: poll_interval_secs(5), quiet_secs(360), max_wait_secs(3600, slack_call을 쓰면 7200)
# base_url은 테스트 전용이야. http 루프백 주소만 받고, 토큰도 따로 저장해.

[agents.pickle]
transport = "slack"
slack_channel = "C...2"     # 다른 비서와 같으면 데몬 시작 오류
slack_user = "U..."
slack_app = "A..."
slack_call = "피클"          # 멘션 대신 메시지 맨 앞에 쓸 이름. 80자까지. Duet은 "Claude"
```
`slack_call`을 쓰는 비서는 자기 일정에 맞춰 확인하고, Duet처럼 한 시간에 한 번 확인하면 답이 한 시간을 조금 넘길 수 있어.
그래서 비서마다 설정을 적지 않아도 되게 `max_wait_secs` 기본값을 7200초로 잡았어.
모르는 키, 0초, 형식이 틀린 ID, 두 비서가 같이 쓰는 `slack_channel`은 데몬 시작 오류야.

## 3. 처음 설정하기 (사람이 1회)
1. **앱 만들기:** https://api.slack.com/apps 에서 Create New App → From a manifest를 고르고 네 워크스페이스에 아래 내용을 넣어.
   ```yaml
   display_information:
     name: nunchi
   features:
     bot_user:
       display_name: nunchi
   oauth_config:
     scopes:
       bot:
         - chat:write
         - groups:history   # 공개 채널을 쓸 거면 channels:history로 바꿔
   ```
   배포(Public Distribution)는 켜지 마. 앱을 만든 워크스페이스 안에서만 써야 읽기 한도가 줄지 않아(4절).
2. **설치:** Install App에서 워크스페이스에 설치하고 Bot User OAuth Token(`xoxb-`)을 복사해.
3. **채널:** 비서마다 혼자 쓰는 비공개 채널을 하나씩 새로 만들고(예: `nunchi-dots`, `nunchi-muse`) 채널마다 nunchi 봇을 초대해. 채널을 같이 쓰면 한 작업을 두 비서가 실행할 수 있어(1절).
   Dots 채널에는 dot도 초대해. Muse·Pickle·Duet은 채널에 봇이 없으니 비서 앱에서 네 Slack을 연결해.
4. **비서에게 한 번 부탁하기:** dot은 dot 채널에서 멘션하고 "이 채널에서는 nunchi 봇의 멘션에도 답해 줘"라고 해.
   Muse·Pickle·Duet에는 각자의 채널 이름을 넣어 "`nunchi-muse` 채널만 정기적으로 확인하고 네 이름을 부르는 글이 있으면 그 스레드에 답해 줘. 다른 `nunchi-` 채널의 글은 읽거나 처리하지 마"라고 해.
5. **로그인:** `nunchi login slack`을 실행하고 토큰을 붙여 넣어. 입력은 보이지 않아. 파이프나 인자로는 받지 않아. 한 번만 하면 slack 경로를 쓰는 비서가 모두 같이 써.
6. **설정 바꾸기:** `$NUNCHI_HOME/config.toml`에서 바꿀 비서의 섹션을 2절처럼 고쳐. 다른 경로의 키(`public_base_url` 등)가 남아 있으면 시작 오류야.
   채널 ID는 채널 세부정보 맨 아래에 있고, 사용자 ID는 프로필의 더 보기 메뉴에서 "멤버 ID 복사"로 얻어.
   앱 ID는 비서가 그 채널에 쓴 메시지를 `conversations.replies`나 `conversations.history`로 읽었을 때 나오는 `app_id`야.
7. **데몬 다시 시작:** `nunchi agents`에 `transport=slack`이 보이면 `nunchi ask --wait dots "연결 확인. 짧게 답해 줘" --timeout 900`으로 확인해.

## 4. 작업 흐름
1. 작업마다 채널에 새 메시지를 하나 보내. 내용은 비서 멘션(또는 `slack_call`), 작업 본문, "최종 답의 마지막 줄에 `[nunchi:done <임의 값>]`을 붙여 줘"라는 안내야. Slack이 받으면 `delivered`를 남겨.
2. 그 스레드만 `conversations.replies`로 확인해. `user`가 `slack_user`이고 `app_id`가 `slack_app`인 메시지만 받아.
   `app_id`가 없는 글은 받지 않으니 네가 스레드에 직접 쓴 글은 답으로 기록되지 않아. 글 내용이나 꼬리말로 비서를 알아보지 않아.
3. 완료 표시가 없는 답은 `progress`, 이 작업의 표시가 있는 답은 표시 앞까지만 `reply`로 기록해. 뒤에 오는 건 버려서 Slack이 붙인 꼬리말이 답에 섞이지 않아.
   [진행 기록 한도](../plan.md#진행-기록-한도)를 넘겨도 스레드를 계속 읽고 최종 답을 조합해.
   비서가 진행 메시지에서 표시를 그대로 언급하면 거기서 끝난 것으로 봐. 그래서 안내문에 진행 메시지에는 붙이지 말라고 적어.
4. 첫 답이 온 뒤 표시 없이 `quiet_secs` 동안 바뀐 게 없으면 마지막 답을 `reply`로 처리해. 한도 안에서는 같은 글이 `progress`에도 남아. 꼬리말은 추측해서 떼지 않고 그대로 둬.
   기본값 360초는 5분마다 확인하는 비서가 쉬는 시간보다 길게 잡은 거야. 답이 하나도 없으면 `max_wait_secs` 뒤에 실패로 끝내.
   그때까지 답이 계속 바뀌고 있었다면 읽은 데까지 `progress`로 남기고 실패로 끝내.

**길이:** 호출할 이름이나 멘션, 이스케이프한 본문과 안내를 합쳐 4,000자까지 받아. 본문은 대략 3,800자야. 넘으면 작업을 만들거나 Slack에 보내지 않아.
이때 `nunchi ask`는 `--wait` 없이도 표준 출력에 아무것도 쓰지 않고, 표준 오류에 사유를 출력한 뒤 종료 코드 1로 끝나.
Slack은 4만 자까지 받지만 약 4,000자를 넘는 `text`를 여러 메시지로 나눌 수 있어서, 작업 하나가 메시지 하나라는 규칙이 깨져.

**나뉜 답:** 최종 답 바로 앞에 이어진 500자 이상의 메시지는 같은 답의 앞부분으로 보고 줄바꿈으로 이어 붙여.
비서는 메시지 한도가 차기 전에도 문단 단위로 답을 나눠. 실제 Dots에게 5,000자쯤을 부탁하자 25자 진행 메시지 뒤에 1,888자, 2,017자, 1,231자(표시 포함)로 왔어.
진행 메시지가 답에 섞이는 건 해가 없지만 답의 일부가 빠지면 안 되니까 기준을 낮게 잡았어. 500자보다 짧은 메시지를 만나면 거기서 멈춰.
표시만 따로 온 메시지면 바로 앞 메시지가 답이야. 앞부분은 표시가 오기 전에 이미 `progress`로 남았을 수 있어.
**남는 한계:** 앞부분 중 하나가 500자보다 짧으면 그 메시지와 그 앞은 `reply`에 들어가지 않아. 그래도 읽은 글은 모두 `progress`로 남으니 답이 중간부터 시작하면 `nunchi history`를 봐.
나뉜 번호 목록은 Slack의 `offset`을 읽어서 8번, 15번처럼 이어지는 번호를 지켜. 표시가 붙은 답 뒤에 비서가 더 쓴 글은 작업이 이미 끝나서 기록하지 않아.

**고친 메시지:** 매번 스레드 전체를 다시 읽어. 두 번 연속 같은 글이면 기록하고, 나중에 고치면 고친 글을 새로 기록해. 편집으로 흘려 쓰는 답이 조각조각 남지 않게 하려는 거야.

**줄바꿈:** `text`는 줄바꿈을 잃을 수 있어서 `blocks`를 먼저 읽어(`rich_text`·`markdown`·`header`·`section`·`context`·`divider`).
모르는 블록이 있거나 블록에 모르는 항목(글 옆의 버튼이나 이미지 같은 `accessory`)이 있으면, 빠지는 내용이 없게 그 메시지 전체를 `text`로 읽어. 굵게 같은 강조는 버리고 코드, 목록, 인용, 링크 주소는 남겨.

**오류:**
- 보내기가 끊기거나 시간 초과, 5xx, `internal_error`·`fatal_error`면 자동으로 다시 보내지 않아. 이미 전달됐을 수 있으니 Slack을 확인해. 429는 Slack이 받지 않은 거라 `Retry-After`만큼 기다렸다 보내.
- 읽기는 429면 `Retry-After`를 지키고, 다른 일시적 오류는 간격을 늘리며 5번(약 31초)까지 다시 시도해. 전체 대기는 `max_wait_secs`를 넘지 않아.
- 토큰 오류면 `nunchi login slack`을 실행하라고 알려 줘.
- 작업을 올린 뒤 읽기에 실패하면, 다시 맡기기 전에 그 스레드를 확인하라고 알려 줘. 비서가 이미 처리했을 수 있어.

**이스케이프:** 본문의 `&`, `<`, `>`는 이스케이프해. 맡긴 글 안의 `<!channel>`이나 다른 멘션이 실제로 울리지 않게 하려는 거야. 받은 `text`는 한 번만 거꾸로 풀어.

**Slack 문서로 확인한 사실(2026-12-24):**
- [chat.postMessage](https://docs.slack.dev/reference/methods/chat.postMessage): 권한 `chat:write`, 채널당 초당 1건쯤, 약 4,000자부터 나눌 수 있고 4만 자에서 잘려. 나뉘면 `split_message_timestamps`가 와.
- [conversations.replies](https://docs.slack.dev/reference/methods/conversations.replies): 커서로 페이지를 넘겨. 내부 앱은 분당 50회 이상이고, 다른 조직에 설치한 미등록 앱은 분당 1회에 15건이야.
- [auth.test](https://docs.slack.dev/reference/methods/auth.test)는 권한이 필요 없어. [429](https://docs.slack.dev/apis/web-api/rate-limits)에는 초 단위 `Retry-After`가 와.
- [글자 규칙](https://docs.slack.dev/messaging/formatting-message-text): `&`, `<`, `>`만 이스케이프해. `link_names`를 안 넣으면 `@channel` 같은 글자는 멘션이 되지 않아.

## 5. 토큰
- 봇 토큰(`xoxb-`)만 받아. Keychain(service `nunchi`, account `slack-bot`, 홈별 접미사)에만 저장해. 한 홈에서 Slack을 쓰는 비서들은 이 토큰을 같이 써.
- 명령은 `nunchi login slack` 하나야. `login pickle`·`login muse`는 비공개 경로의 세션을 뜻해서 비서 이름 대신 경로 이름을 써.
  숨김 입력으로 받고 `auth.test`로 확인한 뒤 저장해. 설정의 `slack_user`가 nunchi 봇 자신이면 거절해.
- `nunchi logout slack`은 이 홈의 로컬 항목만 지워. 설정에 테스트 주소가 있어도 실제 토큰까지 지워. 설정을 읽지 못하면 실제 토큰만 지우고, 테스트 서버의 토큰이 남았을 수 있다고 알리며 종료 코드 1로 끝나. 토큰은 Slack 앱 설정의 OAuth & Permissions에서 따로 폐기해.
  Dots 브리지 키 3개(`dots.md` 3절)와 Pickle·Muse의 비공개 세션은 건드리지 않아.
- 권한은 `chat:write`와 채널 읽기 하나(비공개 채널은 `groups:history`, 공개 채널은 `channels:history`)면 돼. 권한을 바꾸면 앱을 다시 설치해야 적용돼.

## 6. 위험
- 주인이 허락한 뒤에는 비서가 nunchi 봇의 글을 주인의 요청으로 봐. 봇 토큰이 새면 다른 사람이 비서에게 일을 시킬 수 있어. 의심되면 Slack 앱에서 토큰을 폐기하고, 비서에게 봇 글에 답하지 말라고 해.
- **한 작업을 두 비서가 실행할 수 있어:** 전용 채널은 이 위험을 줄일 뿐이야. 네 Slack을 연결한 비서는 네가 볼 수 있는 다른 채널도 읽을 수 있고, nunchi는 그걸 막지 못해.
  nunchi가 다른 비서의 답을 무시해도 그 비서가 이미 한 일은 되돌리지 못해. 예약·결제·발송은 각 비서 앱의 승인을 켜 두고, 맡긴 뒤 스레드에 다른 비서가 답했는지 확인해.
- 맡긴 내용과 답이 Slack에 남고 채널 구성원이 볼 수 있어. 너만 있는 비공개 채널을 써.
- 결제·발송 같은 승인은 지금처럼 비서 앱에서 직접 해. nunchi는 승인 대기를 알아채지 못해서 그동안 `working`으로 보여. 승인을 기다리는 동안 `quiet_secs`가 지나면 "확인 중" 같은 마지막 메시지가 답으로 기록될 수 있어.
- 데몬을 다시 시작하면 그때 기다리던 작업은 실패로 끝나고 스레드를 이어서 읽지 않아. 비서는 계속 일하고 있을 수 있으니, 다시 맡기기 전에 스레드를 확인해.
- 파일과 첨부(`attachments`, 옛 카드 형식이나 링크 미리보기)의 내용은 읽지 못하고, 답에 있었다는 표시도 남지 않아. 답이 비었거나 모자라 보이면 Slack에서 확인해.
- 받은 답은 다른 경로와 똑같이 신뢰할 수 없는 데이터로 다뤄.

## 7. 경로 바꾸기
- 비서의 섹션을 slack 설정으로 바꾸고 데몬을 다시 시작하면 돼. 되돌리는 것도 같아.
- slack 경로에는 브리지나 inbox 서버가 필요 없어서 그 비서 이름을 넣은 `nunchi service install …`은 이유를 알려 주고 거절해.
  이미 띄워 뒀다면 Funnel을 닫고 `uninstall`한 뒤 그 비서를 빼고 다시 설치해.

## 8. 완료 기준
- [x] 가짜 Slack 서버로 전송, 진행과 최종 답, 실제로 본 세 가지 답 모양, 다른 사용자·앱의 답 무시, 멘션 이스케이프, 429, 토큰 오류, 시간 초과를 테스트해.
- [x] 임시 홈에서 실제 Dots(CLI·MCP), Muse·Pickle(CLI)과 왕복했고 원장에 기록됐어.
- [x] 임시 홈에서 실제 Duet과 왕복했고 원장에 기록됐어(2026-12-25, 매시 21분 확인 때 답해서 2분 11초).
- [x] 긴 답이 여러 메시지로 나뉘는 걸 실계정에서 확인했고, 같은 길이로 합쳐지는지 테스트해.
- [x] 500자 기준으로 고친 뒤 실계정 Dots의 긴 답(2,096자·2,242자·865자)이 5,175자로 빠짐없이 합쳐졌어.
- [x] 두 비서가 `slack_channel`을 같이 쓰면 데몬이 시작하지 않아.
- [x] 실제 답의 `blocks`에서 글자가 이스케이프 없이 오고 줄바꿈이 남는 걸 확인했어.
- [ ] 비서마다 전용 채널을 쓸 때 다른 비서가 끼어들지 않는지 실계정으로 봐.
