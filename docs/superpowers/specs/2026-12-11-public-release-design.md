# Public release của HEXUDON: thiết kế

Ngày: 2026-12-11. Trạng thái: chờ người dùng duyệt spec.

## 1. Mục tiêu

Dọn repo `khoazandev/Procon-2026` để public trên GitHub theo kiểu repo `Kyopronitac/procon37-public` của đội Akashi: một README giới thiệu, sơ đồ thư mục, tài liệu thuật toán, tài liệu chiến lược dùng LLM, `AGENTS.md` và `CLAUDE.md` cho AI agent, cùng skill riêng trong `.agents/skills/`.

Bản được public là bản mạnh nhất: bộ giải HEX của bản thi `dayv-n18p` (commit `c1d48c9` trên nhánh `stageA/20261203`), đã được dọn và tách module, với điểm benchmark không thấp hơn `dayv-n18p`.

**Không public khi chưa được người dùng duyệt.** Mọi bước dưới đây dừng trước thao tác chuyển repo sang public.

## 2. Các quyết định đã chốt (2026-12-11)

| Chủ đề | Quyết định |
|---|---|
| Code của Akashi | Repo `procon37-public` không có license. Chỉ public HEX. Không đưa engine C013 (`akashi-c013vn2`, `akashi-c013plus`, `akashi-c013vn`) và các skill chép `procon37-*`. Giữ chỗ cắm engine ngoài và hướng dẫn tự lấy C013 từ repo Akashi. Ghi công Akashi và Tokyo. |
| Lịch sử git | Giữ repo cũ và lịch sử `master` hiện có, sau đó chuyển repo sang public. Người dùng chấp nhận việc email tác giả và các IP LAN riêng trong các commit tài liệu cũ sẽ lộ. |
| Mức dọn code | Sâu: cấu hình thi thành mặc định, xoá code các cờ đã loại, tách file lớn thành module. |
| Ngôn ngữ | README song ngữ Việt và Anh. Tài liệu chi tiết, `AGENTS.md` và skill viết tiếng Việt. Code và comment trong code viết tiếng Anh. |
| Phần Agent | Có đủ 4 mục: `AGENTS.md` + `CLAUDE.md`, skill riêng, tài liệu chiến lược LLM, tool thi live đã dọn. |
| License | MIT. |

## 3. Cấu trúc đích

```text
Procon-2026/
├── README.md            # song ngữ: giới thiệu, kết quả, build/chạy, sơ đồ thư mục, ghi công
├── LICENSE              # MIT, Copyright (c) 2026 HUTECH.01
├── AGENTS.md            # luật cho AI agent
├── CLAUDE.md            # chỉ một dòng "@AGENTS.md"
├── .agents/skills/
│   ├── hex-bench/       # chạy A/B, tổng hợp, quy tắc dừng sớm
│   ├── hex-live/        # chạy trận live, xử lý sự cố
│   └── two-pc/          # setup cụm 2 máy
├── rust_v2/             # bộ giải HEX, thuần std, cấu hình thi là mặc định
├── tools/
│   ├── contest/         # auto-contest, start-contest, pc2-sync, run-match, THI.bat, machine-prep
│   └── bench/           # A/B nhiều exe, tổng hợp kết quả
├── official/            # tài liệu chính thức JP/VN kèm nguồn
└── docs/
    ├── algorithm.md
    ├── llm-strategy.md
    ├── results.md
    └── research-log.md
```

Không đưa vào cây public: `.secrets/`, `.bench/` (1.8 GB, chứa bản sao code Akashi), `lan/`, `abvku/`, `archive/`, `.collab/`, `.superpowers/`, `.claude/settings.local.json`, `.agents/skills/procon37-*`, `.agents/skills/yomiyasu` (không cần), `tools/cli-remote-bot/`, `solver_sota_blueprint.md`, `docs/superpowers/` (nội dung chắt lọc sang `docs/research-log.md`), dữ liệu đề ngày thi của VKU và log có IP hoặc tài khoản.

17 file đang sửa dở trên `master` được lưu vào nhánh local `archive/master-wip` và không bao giờ push.

## 4. Nguồn code và cách gộp

1. Rebuild `c1d48c9` và kiểm tra exe khớp `dayv-n18p` (cùng hành vi trên một trận cố định; nếu build không tái lập được từng byte thì so log `--verbose-days`).
2. Mọi việc dọn làm trên nhánh mới `release/public`, tạo từ `c1d48c9` trong worktree `.bench/release/src`. Không đụng worktree `stageA`.
3. Khi xong, gộp vào `master` bằng **một commit squash**. 53 commit nội bộ của `stageA` (có `AKASHI-SURVEY.md`) không vào lịch sử public.

## 5. Dọn code (3 pha, mỗi pha có cổng)

### Pha A: cấu hình thi thành mặc định

- Bản thi bật 18 cờ trong `run-match.ps1`. 13 cờ HEX (`JOINT_PARTITION, TWO_DAY_FULL, ROLE_RACE, ROLE_RACE_MARGIN, TWO_DAY_ROBUST, TIMEUSE_UDON, LOWFUEL_OBJ, ROLE_FUEL_HORIZON, ROBUST_TRADEOFF, ROBUST_EOD_UDON, LOWFUEL_LINES, TIME_SCALE, UDON_REFIT`) thành hành vi luôn bật. Bỏ phần kiểm tra cờ.
- 5 cờ engine (`LIVE_ENGINE, ENGINE_BRAND_GUARD, ENGINE_SKIP_SMALL_FLEET, ENGINE_SKIP_LONG_MATCH, ENGINE_SKIP_SHORT_DAY`) bật tự động khi có engine ngoài (`--engine <exe>` hoặc `HEXUDON_LIVE_ENGINE_EXE`). Không có engine thì HEX chạy một mình, như `-NoEngine`.
- Các nút chỉnh số (`DAY_POLL_MIN_MS`, `ENGINE_SELECT_MS`, margin, threads) thành tuỳ chọn CLI, mặc định bằng giá trị lúc thi.

### Pha B: xoá code các cờ đã loại

- Hiện có 125 tên `HEXUDON_*`. Sau pha A, các cờ còn lại đều tắt lúc thi. Xoá mọi nhánh code chỉ chạy khi bật một cờ như vậy, cùng các hàm, struct và test chỉ phục vụ chúng. Riêng các nút chẩn đoán (log `--verbose-days`) thì giữ.
- Xoá module không còn được gọi (kiểm tra bằng `cargo build` không cảnh báo dead code, rồi grep).
- Giữ: `arena` (tester cục bộ), `cluster` (worker HEX cho máy 2), `wire`, `http_client`, chỗ cắm engine ngoài và adapter `arena/akashi.rs` (code của mình gọi exe ngoài).
- Mỗi cờ bị xoá có một dòng trong `docs/research-log.md` ghi lý do loại, lấy từ plan doc.

### Pha C: tách module

- Chỉ di chuyển code, không đổi logic. Test đi theo code.
- Mục tiêu: không file nào trên 2.000 dòng. Ưu tiên `solver.rs` (26.583 dòng), `polish.rs` (12.962), `hk_vrp.rs`, `arena.rs`, `http_client.rs`, `pool.rs`.
- Tên module theo khái niệm thuật toán (ví dụ `solver/day_plan`, `solver/two_day`, `solver/roles`, `polish/terminal`) để `docs/algorithm.md` trỏ thẳng vào được.

### Cổng sau mỗi pha

1. `cargo build --release` không lỗi và `cargo test` pass toàn bộ.
2. Benchmark bản mới với `dayv-n18p` (bật cờ thi) bằng `tools/bench`, mỗi phía một exe, 10 s/ngày:
   - Bộ bản đồ: 6 bản đồ VN của round 1 benchmark (`Veasy1, Vmedium1, Vmedium31, Vhard1, Vhard31, Vvhard1`) cùng 15 bản đồ JP trong `official/jp/maps`.
   - Chạy hai chế độ: HEX một mình, và có engine (dùng exe C013 cục bộ, chỉ để đo).
   - Chạy từng bản đồ. Dừng ngay khi bản mới mất thương hiệu ở một bản đồ hoặc tổng udon cộng dồn thấp hơn quá 0,5 %.
3. Qua cổng thì commit vào `release/public`. Không qua thì tìm lỗi rồi chạy lại cổng, không hạ chuẩn.

Không build hay test khi benchmark đang chạy trên cùng máy. Có thể dùng máy 2 để chạy benchmark song song.

## 6. Tool, tài liệu và phần Agent

### Tool thi (`tools/contest/`)

- Chuyển `auto-contest.ps1`, `start-contest.ps1`, `pc2-sync.ps1`, `run-match.ps1`, `THI.bat` và `contest-mode` (đổi tên thành `machine-prep`).
- Bỏ mọi IP, team id, tài khoản và đường dẫn máy riêng. Tất cả đọc từ `contest.local.json` (gitignored), kèm file mẫu `contest.example.json`.
- Đường dẫn exe tính tương đối từ gốc repo. Thêm README ngắn có bảng lệnh.

### Tool benchmark (`tools/bench/`)

- Bản A/B nhận một exe và một bộ cờ cho mỗi config, cùng script tổng hợp (từ `ab.ps1` và `abagg.py`).
- Bộ bản đồ sinh để test lấy từ bản đồ VN tự sinh của mình. Không dùng đề của VKU.

### Tài liệu

- `README.md` song ngữ: giới thiệu bài toán, kết quả, build và chạy (local arena, trận live, 2 máy), sơ đồ thư mục, mục "Ghi công" (Akashi `procon37-public`, Tokyo KOSEN) và giải thích vì sao C013 không nằm trong repo.
- `docs/algorithm.md`: luồng một ngày (chọn vai, lập kế hoạch 2 ngày, polish, refit udon, guard), song song và cụm 2 máy, mỗi phần trỏ tới module.
- `docs/llm-strategy.md`: cách đội dùng Claude Code và Codex (vòng nghiên cứu tự động, cờ mặc định tắt, cổng benchmark dừng sớm, hook, memory, worktree), con số thực tế và bài học.
- `docs/results.md`: bảng benchmark so với C013 (chỉ số liệu, không có code) và 7 trận ngày 10/12 (chỉ điểm của đội mình).
- `docs/research-log.md`: ý tưởng đã nhận và đã loại, mỗi ý một dòng lý do.

### Phần Agent

- `AGENTS.md` có các phần sau:
  - Vòng nghiên cứu: giả thuyết gắn với khoảng cách đo được, chẩn đoán bằng log, cài sau cờ mặc định tắt, `cargo test`, A/B dừng sớm, nhận hoặc loại, ghi `research-log`.
  - Luật cứng: không build khi benchmark chạy, không thêm crate, không commit bí mật, không để lại tiến trình mồ côi, PowerShell 5.1.
  - Cách giữ code của bên thứ ba ở ngoài repo.
- `CLAUDE.md` chỉ có `@AGENTS.md`. Hướng dẫn riêng hiện tại của `CLAUDE.md` được thay thế.
- Skill `hex-bench`, `hex-live`, `two-pc` viết mới, không lấy từ Akashi.

### `official/`

Giữ tài liệu JP (procon.gr.jp) và VN (PDF đề, `openapi.json`) kèm bảng nguồn như hiện tại. Bỏ `jp/server` nếu có file nhị phân.

## 7. Quét trước khi public

1. **Cây file:** grep mật khẩu, token, `Bearer`, IP `172.26.`/`192.168.`, email, tên tài khoản, `C:\Users\`, `D:\Procon_2`.
2. **Lịch sử `master` sau squash:** chạy lại các mẫu trên. Lịch sử cũ đã được chấp nhận, nhưng nếu thấy mật khẩu hay token thật thì dừng và báo người dùng.
3. **Không có code Akashi:** so hash từng file với `.bench/akashi-*` và grep các định danh đặc trưng của C013.
4. **Clone sạch:** clone ra thư mục mới, build và `cargo test` pass, chạy một trận arena ngắn.
5. **Xem trước:** push lên `origin/master` (repo vẫn private) để người dùng xem trên GitHub.
6. **Public:** chỉ chuyển repo sang public khi người dùng nói rõ là duyệt.

## 8. Rủi ro

- **Tách module có thể đổi hành vi một cách âm thầm**, ví dụ thứ tự khởi tạo hay hằng số trùng tên. Đã có cổng benchmark ở mỗi pha để bắt.
- **Benchmark tốn vài giờ CPU mỗi pha.** Chạy khi máy rảnh, dùng thêm máy 2 nếu được.
- **Bộ giải không tất định** (đa luồng, giới hạn thời gian). Vì vậy so sánh theo tổng và theo số thương hiệu, không so từng byte.
- **Ghi công:** các ý tưởng lấy từ Akashi và Tokyo (trọng số ngày, terminal evaluation, portfolio) vẫn nằm trong code của mình và giữ ghi chú ghi công.
