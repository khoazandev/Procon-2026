# HEXUDON

Bộ giải Rust thuần (không crate ngoài) cho phần thi đối kháng "HEXUDON" của Procon Việt Nam 2026 / NAPROCK 18.

HEXUDON điều khiển đội xe tuần tra (thu udon) và xe tiếp nhiên liệu trên lưới lục giác, tối đa hóa lần lượt: số thương hiệu udon khác nhau cả trận, tổng thương hiệu theo ngày, tổng số phần udon, rồi thời gian phản hồi. Mỗi ngày có hạn thời gian; bộ giải chia thời gian cho lập kế hoạch nhiều ngày, chọn vai xe trước trận và dùng thêm máy thứ hai qua cụm TCP. Repo cũng chứa server giả lập, đấu trường benchmark và script chạy trận thật.

## Kết quả

Tóm tắt kết quả benchmark và trận thật: [docs/results.md](docs/results.md).

## Build

Cần LLVM-MinGW UCRT và rustup toolchain `stable-x86_64-pc-windows-gnu`.

```
rust_v2\build.ps1 -Test
```

## Chạy

- Đấu trường cục bộ: `hexudon bench-jp --maps final_m1`
- Server live cục bộ: `tools/bench/live-smoke.sh`
- Ngày thi: [tools/contest/README.md](tools/contest/README.md)
- Hai máy: trên máy 2 chạy `hexudon worker --connect <IP:PORT>`
- Engine ngoài: `hexudon play ... --engine <EXE> --engine-select-ms <MS> --poll-min-ms <MS>`

## Cấu trúc thư mục

```text
rust_v2/        mã nguồn Rust (src/, Cargo.toml, build.ps1)
tools/bench/    gate A/B giữa hai bản build, live-smoke, gatesum.py
tools/contest/  script ngày thi (THI.bat, auto-contest.ps1, pc2-sync.ps1)
official/       đề thi, Q&A, OpenAPI, bản đồ JP và điểm các đội
docs/           tài liệu thuật toán, kết quả, nhật ký nghiên cứu
.agents/skills/ skill cho agent: hex-bench, hex-live, two-pc
```

## Tài liệu

- [docs/algorithm.md](docs/algorithm.md): thuật toán
- [docs/results.md](docs/results.md): kết quả
- [docs/llm-strategy.md](docs/llm-strategy.md): cách làm việc với LLM agent
- [docs/research-log.md](docs/research-log.md): nhật ký nghiên cứu (ý tưởng đã nhận, cờ đã loại và hướng nghiên cứu còn mở)
- [tools/bench/README.md](tools/bench/README.md), [tools/contest/README.md](tools/contest/README.md)
- [AGENTS.md](AGENTS.md): hướng dẫn cho agent

## Ghi công / Credits

- Akashi, <https://github.com/Kyopronitac/procon37-public>: bộ lập kế hoạch C013 và các ý tưởng được nêu trong [docs/algorithm.md](docs/algorithm.md).
- Tokyo KOSEN: ý tưởng ủ nhiệt (simulated annealing) cho 3 ngày cùng lúc và trọng số ngày 100:70:49.
- C013 không nằm trong repo này vì repo gốc không có giấy phép. Bạn có thể tự tải về, build rồi dùng như engine ngoài qua `--engine` (hoặc `HEXUDON_ARENA_AKASHI_EXE` cho `bench-jp`).

## Giấy phép

MIT, xem [LICENSE](LICENSE).

## English

HEXUDON is a pure Rust solver (no external crates) for the "HEXUDON" head-to-head task of Procon Vietnam 2026 / NAPROCK 18. It drives a fleet of patrol agents (collecting udon) and refuel agents on a hex grid, maximising in order: distinct udon brands over the match, the sum of per-day brands, total udon servings, then response time. Each day has a time limit; the solver splits it between multi-day planning, picks agent roles before the match, and can use a second machine over a TCP cluster. The repo also ships a local server, a benchmark arena and the contest-day scripts.

### Results

Benchmark and live-match summary: [docs/results.md](docs/results.md).

### Build

Requires LLVM-MinGW UCRT and the rustup toolchain `stable-x86_64-pc-windows-gnu`.

```
rust_v2\build.ps1 -Test
```

### Run

- Local arena: `hexudon bench-jp --maps final_m1`
- Local live server: `tools/bench/live-smoke.sh`
- Contest day: [tools/contest/README.md](tools/contest/README.md)
- Two machines: on machine 2 run `hexudon worker --connect <IP:PORT>`
- External engine: `hexudon play ... --engine <EXE> --engine-select-ms <MS> --poll-min-ms <MS>`

### Directory layout

```text
rust_v2/        Rust sources (src/, Cargo.toml, build.ps1)
tools/bench/    A/B gate between two builds, live-smoke, gatesum.py
tools/contest/  contest-day scripts (THI.bat, auto-contest.ps1, pc2-sync.ps1)
official/       problem statements, Q&A, OpenAPI, JP maps and team scores
docs/           algorithm, results, research log
.agents/skills/ agent skills: hex-bench, hex-live, two-pc
```

### Docs

- [docs/algorithm.md](docs/algorithm.md): algorithm
- [docs/results.md](docs/results.md): results
- [docs/llm-strategy.md](docs/llm-strategy.md): working with LLM agents
- [docs/research-log.md](docs/research-log.md): research log (adopted ideas, rejected experiments, and open research directions)
- [tools/bench/README.md](tools/bench/README.md), [tools/contest/README.md](tools/contest/README.md)
- [AGENTS.md](AGENTS.md): agent guide (Vietnamese)

### Credits

- Akashi, <https://github.com/Kyopronitac/procon37-public>: the C013 planner and the ideas named in [docs/algorithm.md](docs/algorithm.md).
- Tokyo KOSEN: the idea of simulated annealing over 3 days at once and the 100:70:49 day weights.
- C013 is not included because its repository has no licence. You can download and build it yourself and use it as an external engine through `--engine` (or `HEXUDON_ARENA_AKASHI_EXE` for `bench-jp`).

### License

MIT, see [LICENSE](LICENSE).
