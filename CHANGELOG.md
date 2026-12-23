# Changelog

## [0.2.0](https://github.com/kristoferssolo/tocca/releases/tag/v0.2.0) - 2026-12-23

### Features

- Find keybindings by other names ([#52](https://github.com/kristoferssolo/tocca/pull/52))
- Render suggested changes in review comments ([#56](https://github.com/kristoferssolo/tocca/pull/56))
- Mark drafts ready and share them in one click ([#57](https://github.com/kristoferssolo/tocca/pull/57))

### Bug fixes

- Keep Jira app Slack DMs out of the inbox ([#49](https://github.com/kristoferssolo/tocca/pull/49))
- Keep merged work from getting lost in standup drafts ([#53](https://github.com/kristoferssolo/tocca/pull/53))
- Make expanded tasks and open sections easier to spot ([#55](https://github.com/kristoferssolo/tocca/pull/55))
- Settle merged work only after its ticket moves ([#54](https://github.com/kristoferssolo/tocca/pull/54))

### Performance

- Split oversized source files into modules ([#51](https://github.com/kristoferssolo/tocca/pull/51))

### Documentation

- Split the README into focused guides ([#50](https://github.com/kristoferssolo/tocca/pull/50))

**Full changelog:** https://github.com/kristoferssolo/tocca/compare/v0.1.0...v0.2.0

## [0.1.0](https://github.com/kristoferssolo/tocca/releases/tag/v0.1.0) - 2026-12-18

### Features

- **domain:** Add shared thread model and module layout ([d9aa2b6](https://github.com/kristoferssolo/tocca/commit/d9aa2b6010ad9116a3c2472817f9d6456a5bf958))
- **domain:** Find ticket keys in branch names and text ([567ee4a](https://github.com/kristoferssolo/tocca/commit/567ee4af960f3fbe7050e3d066ef36b82c5f5bb5))
- **jira:** Read assigned tickets and transition them by status ([8f7ef33](https://github.com/kristoferssolo/tocca/commit/8f7ef33fb063dcbf8db74cec42c94b6f90d97de7))
- **github:** Fetch pull requests and review threads ([b4aad4d](https://github.com/kristoferssolo/tocca/commit/b4aad4ddfb26f3bfadb40996a303d711ceae4178))
- **engine:** Derive inbox threads from contexts ([9d60696](https://github.com/kristoferssolo/tocca/commit/9d60696f0c7c8a239d7a2aa441ea438c44ea591a))
- **store:** Add the local sqlite store and its schema ([0302890](https://github.com/kristoferssolo/tocca/commit/03028902c82febc412c8f25658bc66949e09576c))
- **ui:** Serve fixture threads to a thread sidebar and panel ([d2c067d](https://github.com/kristoferssolo/tocca/commit/d2c067dd2483bcc8a76deaa46fffaad19c750a63))
- **standup:** Draft updates from inbox threads ([92ff482](https://github.com/kristoferssolo/tocca/commit/92ff4828a5bfad9ce1eca35ce1323bdf35bf41a2))
- **config:** Load local settings and store source tokens ([d18217d](https://github.com/kristoferssolo/tocca/commit/d18217d2923771591bd34c4672c8b0c672ca8f64))
- **slack:** Read threads and share pull requests for review ([bb89b23](https://github.com/kristoferssolo/tocca/commit/bb89b23236dd0b5baaec5428b10fefbbb8d34755))
- **cli:** Add tocca auth subcommand ([7686cf3](https://github.com/kristoferssolo/tocca/commit/7686cf3ec377a155cd1695b8a7918975c0922695))
- **store:** Persist sync snapshots atomically ([f6a6629](https://github.com/kristoferssolo/tocca/commit/f6a66299fbcce9149443a96532a128e08709cbcf))
- **sync:** Add the sync service with polling and actions ([464ef50](https://github.com/kristoferssolo/tocca/commit/464ef50b6d0b2dc55f710bd2ad3822102d754e31))
- **slack:** Add the sync adapter and resolve user mentions ([b486b5f](https://github.com/kristoferssolo/tocca/commit/b486b5f64ad4b962f51d372dbe1dd2b859723685))
- **api:** Serve the inbox from the sync service ([82f06a9](https://github.com/kristoferssolo/tocca/commit/82f06a9d1c82554d4853f4a40c7a041a3581d9e5))
- **ui:** Wire the inbox to the server functions ([d2b6d75](https://github.com/kristoferssolo/tocca/commit/d2b6d7500db8ecdcd7bc90fad974c14ac4618b15))
- **backend:** Sync slack threads ([85ad57f](https://github.com/kristoferssolo/tocca/commit/85ad57f2ac74e4a947d4a855e9ae8eee46239199))
- **ui:** Move draft standup to the inbox header ([fc98686](https://github.com/kristoferssolo/tocca/commit/fc9868640a5d06d80b2e2669c150ede3b6c7f16e))
- **engine:** Link slack threads to pull requests ([7d22d55](https://github.com/kristoferssolo/tocca/commit/7d22d55257ccf88d4fd2b5cb058932a4edadb7ad))
- **ui:** Adopt the quiet palette, two-line rows, and transitions ([7d4408a](https://github.com/kristoferssolo/tocca/commit/7d4408af508243724c9199b1f6b59ce10f5a44e7))
- **ui:** Animate sidebar rows with t3code's list motion ([8498370](https://github.com/kristoferssolo/tocca/commit/84983706042e9e770401cb4255bcc04fbd10e887))
- **ui:** Show labels on icon buttons ([712bf3b](https://github.com/kristoferssolo/tocca/commit/712bf3b36a19798cf84e8092ca4f3bc46206aa46))
- **config:** Add auto-settle and staging workflow settings ([a376432](https://github.com/kristoferssolo/tocca/commit/a37643264caf02c1170625487e506b17de4f1c04))
- **github:** Track whether merged pull requests reached staging ([afef9cc](https://github.com/kristoferssolo/tocca/commit/afef9ccfe20bdf6fb1f07336fc0c6b52e2997a71))
- **store:** Record automatic ticket transition attempts ([47bdfc1](https://github.com/kristoferssolo/tocca/commit/47bdfc1260554ea311a49fed6b344c7a3a673a4b))
- **engine:** Settle merged threads and move staged tickets automatically ([624836c](https://github.com/kristoferssolo/tocca/commit/624836ce1396f4beae5e1e947f2e52c0bdba8ae4))
- **sync:** Apply automatic ticket transitions after refreshes ([eee77e7](https://github.com/kristoferssolo/tocca/commit/eee77e72759ed2214ff4d2fd5f1a4478e505b364))
- **ui:** Color context icons by source app ([68cce17](https://github.com/kristoferssolo/tocca/commit/68cce178a7fe4b5b5e1b9ec4817eb271a5be00c7))
- **ui:** Switch threads without the panel fade ([79c3e5e](https://github.com/kristoferssolo/tocca/commit/79c3e5e21b64dafeaeed61644d4b9451e791b41a))
- **slack:** Keep the root message of long threads ([da7894e](https://github.com/kristoferssolo/tocca/commit/da7894eb36f02ae2c848c5f7a9bf7f30b3b5870f))
- **ui:** Show slack conversation history ([aa2ff82](https://github.com/kristoferssolo/tocca/commit/aa2ff827744baea693b004f8c781b1a953a07381))
- **ui:** Label the settle row action ([126d17a](https://github.com/kristoferssolo/tocca/commit/126d17a9a586f170a3f673aa0ded85d44ce58941))
- **engine:** Collect untouched asks in a todo section ([f661b2b](https://github.com/kristoferssolo/tocca/commit/f661b2b13c6d49b535d8473fc28112dc56fc59f6))
- **slack:** Parse mrkdwn and show plain thread titles ([b4d05b9](https://github.com/kristoferssolo/tocca/commit/b4d05b95889e7eaf86c1b7fde43b9878a99bee80))
- **ui:** Render messages as a formatted chat transcript ([3d95824](https://github.com/kristoferssolo/tocca/commit/3d9582410ed135f86166a773195a1ce9bba96e14))
- **ui:** Lay out slack messages as a readable document ([77e1506](https://github.com/kristoferssolo/tocca/commit/77e1506885e2c77cd59409e7f5a09dcb13e42b09))
- **ui:** Replace the system title bar with an app bar ([d1a8c85](https://github.com/kristoferssolo/tocca/commit/d1a8c856b319f1fa5e292db95e56bd4689bcac0c))
- **ui:** Reopen threads where they were left ([f7bbf93](https://github.com/kristoferssolo/tocca/commit/f7bbf938152da71b84c2d518ecbc4ca9b8998da7))
- Add the app icon and favicon ([390c45f](https://github.com/kristoferssolo/tocca/commit/390c45f640500a2285b69df03d2e9133c128e019))
- **jira:** Fetch ticket descriptions and comments ([fa0ec3d](https://github.com/kristoferssolo/tocca/commit/fa0ec3df00d5c81bc17c6e08b0f6f629a9a8a006))
- **ui:** Show ticket descriptions and comments ([62cd351](https://github.com/kristoferssolo/tocca/commit/62cd3519403916651cecba7e169b828b1d045b95))
- **ui:** Show a sync icon beside the last sync time ([dd9a2bc](https://github.com/kristoferssolo/tocca/commit/dd9a2bcfd2944d6fe4ed8d103fb42f3c1b79a992))
- **ui:** Flag new todo threads until they are opened ([70c204d](https://github.com/kristoferssolo/tocca/commit/70c204ddbeb10c2a08a36c2116694f6d660b5f64))
- **ui:** Replace the sidebar and reader with an expandable work outline ([e5cc337](https://github.com/kristoferssolo/tocca/commit/e5cc337b50111fc54f7dbc6e64b29d22bb16c192))
- **github:** Fetch and show pull request descriptions ([7d876cb](https://github.com/kristoferssolo/tocca/commit/7d876cbbb8f0e423fa94a2ebeefee2a6a4511a7f))
- **ui:** Fold long ticket and pull request descriptions ([680f632](https://github.com/kristoferssolo/tocca/commit/680f63241fe0c46fff92efa0314bb21027bfd983))
- **ui:** Highlight mentions of the user in messages ([884a149](https://github.com/kristoferssolo/tocca/commit/884a1499d3f3f29c0412a200604c60b26dc71ab3))
- **sync:** Track asks, hand-set conversation statuses, and start ([8612fa3](https://github.com/kristoferssolo/tocca/commit/8612fa345a8421da7ae35caf19b600d1a49c1706))
- **ui:** Show context tabs beside the open conversation ([c8e396b](https://github.com/kristoferssolo/tocca/commit/c8e396be7aa709c999b593e4abec7a35e812ba8f))
- **ui:** Fold long Jira comments ([a846b45](https://github.com/kristoferssolo/tocca/commit/a846b45c9f3b5269f489ee864114fb72d8d0ba1b))
- **slack:** Treat each top-level DM message as its own conversation ([7dc8a22](https://github.com/kristoferssolo/tocca/commit/7dc8a229d5238c9ae19cc9523bdb70c9e636c409))
- **jira:** Read ticket relations and mark blocked work ([28a04ce](https://github.com/kristoferssolo/tocca/commit/28a04cebf92c0c14f8972d4ef299b5586a486d70))
- **jira:** Add ticket links and parents from the ticket header ([8e732d4](https://github.com/kristoferssolo/tocca/commit/8e732d4dbda7cd32ca0886bcf4a5445d1379a9b5))
- **github:** Keep pull request branch names ([ad3f94d](https://github.com/kristoferssolo/tocca/commit/ad3f94d08d5c60ea19c7d941be9c260e71ffc401))
- **slack:** Post several pull requests as one review stack ([306f752](https://github.com/kristoferssolo/tocca/commit/306f7528ccc91954452f211e6aa861f34a3c903c))
- **engine:** Offer one review share for a stack of pull requests ([f902000](https://github.com/kristoferssolo/tocca/commit/f902000e33b23d5b23084f5542853b2f2a061e0b))
- **store:** Save where the user placed contexts by hand ([48b4b4d](https://github.com/kristoferssolo/tocca/commit/48b4b4d08d98ff95c3229a5a03546442bb692f37))
- Add tickets to work items and move contexts by hand ([ba9e14a](https://github.com/kristoferssolo/tocca/commit/ba9e14a7a7d0040585b508552ae3cbcf0e232aa5))
- **ui:** Add a quick mark done button beside each status ([acbea5e](https://github.com/kristoferssolo/tocca/commit/acbea5ecc9a30e27de5a1a624247b30f1395aad9))
- Take up asks when a ticket is started in Jira ([#5](https://github.com/kristoferssolo/tocca/pull/5))
- Open waiting, snoozed, and settled in place from a pinned bar ([#6](https://github.com/kristoferssolo/tocca/pull/6))
- Link side tabs to their work item and animate reordering ([#7](https://github.com/kristoferssolo/tocca/pull/7))
- Show unread conversations and mark them read ([#3](https://github.com/kristoferssolo/tocca/pull/3))
- Snooze from editable presets ([#8](https://github.com/kristoferssolo/tocca/pull/8))
- Show Jira attachments in ticket descriptions and comments ([#9](https://github.com/kristoferssolo/tocca/pull/9))
- Add an in-app settings screen ([#12](https://github.com/kristoferssolo/tocca/pull/12))
- Add work-item Waiting with optional reminders ([#14](https://github.com/kristoferssolo/tocca/pull/14))
- Log sync and startup problems to a private file ([#15](https://github.com/kristoferssolo/tocca/pull/15))
- Support Linux desktop settings, credentials and installation ([#17](https://github.com/kristoferssolo/tocca/pull/17))
- Add workspace navigator and details sidebars ([#16](https://github.com/kristoferssolo/tocca/pull/16))
- Choose Claude or Codex to draft standups ([#20](https://github.com/kristoferssolo/tocca/pull/20))
- Add keyboard shortcuts with remapping ([#24](https://github.com/kristoferssolo/tocca/pull/24))
- Count anything awaited from others as a blocker ([#25](https://github.com/kristoferssolo/tocca/pull/25))
- Add a Needs attention split view ([#26](https://github.com/kristoferssolo/tocca/pull/26))
- Shorten standup drafts and make the prompt editable ([#28](https://github.com/kristoferssolo/tocca/pull/28))
- Move search to the top of the sidebar ([#29](https://github.com/kristoferssolo/tocca/pull/29))
- Show Settings and the standup draft as sidebar icons ([#31](https://github.com/kristoferssolo/tocca/pull/31))
- Edit standup drafts and save one for later ([#32](https://github.com/kristoferssolo/tocca/pull/32))
- Search from a field at the top of the sidebar ([#33](https://github.com/kristoferssolo/tocca/pull/33))
- Split Settings into sections with their own list ([#30](https://github.com/kristoferssolo/tocca/pull/30))
- Simplify the PR reviews view ([#34](https://github.com/kristoferssolo/tocca/pull/34))
- Add keys for an open standup draft ([#35](https://github.com/kristoferssolo/tocca/pull/35))
- Exclude Slack channels from the inbox ([#36](https://github.com/kristoferssolo/tocca/pull/36))
- Put every way to dismiss work under one Done button ([#43](https://github.com/kristoferssolo/tocca/pull/43))
- Stop standup drafts from repeating finished work ([#42](https://github.com/kristoferssolo/tocca/pull/42))

### Bug fixes

- **jira:** Skip malformed search issues ([a695fe7](https://github.com/kristoferssolo/tocca/commit/a695fe7adb604243fcc7211b9d9ab1390f037ccf))
- **slack:** Skip conversations the token cannot read ([92df5cc](https://github.com/kristoferssolo/tocca/commit/92df5ccdbc8ef04f7a2afa9d5bb409977f49d901))
- **config:** Read and write tokens through the security tool ([7a3a789](https://github.com/kristoferssolo/tocca/commit/7a3a78979eb7dd405b0949da604ae38dddac07df))
- **ui:** Keep row titles clear of the hover actions ([790b774](https://github.com/kristoferssolo/tocca/commit/790b774c82e27ba2d923658e8db51c7f5d65c56a))
- **engine:** Settle slack threads where the user spoke last ([a906c19](https://github.com/kristoferssolo/tocca/commit/a906c19b2c0049cb6c54884104e65e94055c41c9))
- **engine:** Keep tickets in qa from moving back to review ([6daf579](https://github.com/kristoferssolo/tocca/commit/6daf5797b9decf9029686fbb34e2a7639b9b278c))
- **slack:** Show forwarded messages and uploads without text ([0309dad](https://github.com/kristoferssolo/tocca/commit/0309dad3aedf450875b482f4de42f5f67d8f4a23))
- **build:** Install llvm-tools so dx can strip release binaries ([c668473](https://github.com/kristoferssolo/tocca/commit/c6684737514ea01320550654f03ce44eb28c054d))
- **jira:** Step through to-do statuses on the way to a transition target ([c01bce5](https://github.com/kristoferssolo/tocca/commit/c01bce5e5f4622f49ad64dd978241a0f3a1c69db))
- **ui:** Say what start does and list work in one section ([20218cc](https://github.com/kristoferssolo/tocca/commit/20218cc9302569de0f438a9423e2adcb5183208b))
- **ui:** Size the status select to its chosen label ([589719b](https://github.com/kristoferssolo/tocca/commit/589719b4d9d416fae567ffa276737f89b077cac0))
- Keep the quick Done check off the open side tab ([#10](https://github.com/kristoferssolo/tocca/pull/10))
- Show the side tab quick Done check only on hover ([#11](https://github.com/kristoferssolo/tocca/pull/11))
- Find Claude CLI when opened from Finder ([#19](https://github.com/kristoferssolo/tocca/pull/19))
- Return asks to Todo when a ticket moves back ([#21](https://github.com/kristoferssolo/tocca/pull/21))
- Stop Jira app notices from reopening work ([#23](https://github.com/kristoferssolo/tocca/pull/23))
- Keep settled Slack threads quiet until mentioned ([#27](https://github.com/kristoferssolo/tocca/pull/27))
- Drop approved pull requests from PR reviews ([#37](https://github.com/kristoferssolo/tocca/pull/37))
- Align the open review's title with its row and details ([#38](https://github.com/kristoferssolo/tocca/pull/38))
- Give reminders a bell icon ([#39](https://github.com/kristoferssolo/tocca/pull/39))
- Keep finished work from returning to Todo ([#40](https://github.com/kristoferssolo/tocca/pull/40))
- Render description tables as tables ([#41](https://github.com/kristoferssolo/tocca/pull/41))

### Performance

- Speed up inbox search and recent activity ([#18](https://github.com/kristoferssolo/tocca/pull/18))

### Refactoring

- **github:** Reuse the sync client across refreshes ([634104c](https://github.com/kristoferssolo/tocca/commit/634104c75c1d9ae08c158682e2ccc01b758eebd2))
- Reuse connections, clients, and snapshots across the app ([cc10f2c](https://github.com/kristoferssolo/tocca/commit/cc10f2cacc3bba17175da19b248397e89baaa95a))
- Hoist inline qualified paths and local imports to top level ([594a669](https://github.com/kristoferssolo/tocca/commit/594a669f2dd81b6ce68b5d5a3baf4d33c1fcdd9e))
- Reduce allocations on hot paths ([a017823](https://github.com/kristoferssolo/tocca/commit/a0178239ce0207739789fb4e011bbb29a1f4e56b))
- **sources:** Avoid redundant JSON parsing and Slack fetches ([6c30445](https://github.com/kristoferssolo/tocca/commit/6c30445042345e0fa4b92e272da4b3cd354dab73))
- **ui:** Narrow reactive subscriptions and reduce allocations ([eb5d7e4](https://github.com/kristoferssolo/tocca/commit/eb5d7e40c724167a9ff36f1460d0daba017d9f13))
- Cut CI time by about a third ([#44](https://github.com/kristoferssolo/tocca/pull/44))

### Documentation

- Tighten the README and fix stale details ([#45](https://github.com/kristoferssolo/tocca/pull/45))
- Publish releases with notes from git-cliff ([#46](https://github.com/kristoferssolo/tocca/pull/46))

<!-- generated by git-cliff -->
