@README.md

# HEXUDON: hướng dẫn cho agent

## Đọc trước

Đọc theo thứ tự trước khi đề xuất thay đổi thuật toán hoặc chạy thí nghiệm mới:

1. [docs/algorithm.md](docs/algorithm.md): bộ giải hoạt động thế nào.
2. [docs/research-log.md](docs/research-log.md): các ý tưởng đã nhận, đã loại và hướng nghiên cứu còn mở.
3. [docs/results.md](docs/results.md): số đo benchmark và kết quả thi đấu.
4. [docs/llm-strategy.md](docs/llm-strategy.md): quy trình nghiên cứu bằng agent.
5. [tools/bench/README.md](tools/bench/README.md): cách đo đối chứng A/B và đọc kết quả gate.

## Mục tiêu nghiên cứu

Đánh bại bộ giải mạnh nhất đã biết trên bộ bản đồ JP. "Ổn định" nghĩa là HEX thắng ít nhất 90 % số trận ghép cặp trên mỗi bản đồ, và lần chạy tệ nhất của HEX vẫn hơn trung bình của đối thủ. Chỉ số trung bình cao hơn là chưa đủ. Cả hai bên dùng cùng số luồng và cùng thời gian mỗi ngày.

## Vòng nghiên cứu

1. Đặt một giả thuyết gắn với một khoảng cách đã đo được.
2. Chẩn đoán bằng log (`--verbose-days`, các dòng `[eod d=...]`, `[shadow]`, `[two-day-full]`, `[time-trace]`) trước khi sửa code.
3. Cài đặt sau một cờ `HEXUDON_*`, mặc định tắt.
4. Build và test: `rust_v2/build.ps1 -Test`. Mọi test phải đạt.
5. Chạy `tools/bench/gate.sh` từng map một, dừng sớm khi mất thương hiệu (xem skill `hex-bench`).
6. Nhận hoặc bác bỏ: chỉ nhận khi tổng cải thiện và không map nào tệ đi quá nhiễu. Ý tưởng bị bác thì xóa code.
7. Ghi một dòng kết quả vào `docs/research-log.md`.

## Luật cứng

- Không build hay test trong lúc benchmark đang chạy: CPU bị tranh chấp làm sai số liệu. Áp dụng cả cho Codex.
- Không thêm crate mới.
- Không bao giờ commit `.secrets/` hoặc `tools/contest/contest.local.json`.
- Không để lại process mồ côi: chỉ kill process do mình khởi động.
- PowerShell 5.1: không dùng `&&`/`||`, không dùng `2>&1` với lệnh native.
- Không sửa hook, không bỏ qua hook.
- Commit message ghi công ý tưởng từ bên ngoài (Akashi, Tokyo KOSEN) khi dùng.

## Code của bên thứ ba

`Kyopronitac/procon37-public` của Akashi không có giấy phép. Không chép code của nó vào repo này. Muốn dùng làm engine ngoài thì chỉ chạy qua `--engine` (`hexudon play`) hoặc `HEXUDON_ARENA_AKASHI_EXE` (`bench-jp`).

## Dùng Codex

```
codex exec -s workspace-write -C <worktree> "<prompt>" < /dev/null
```

Bắt buộc chuyển hướng stdin (`< /dev/null`), nếu không lệnh treo. Dặn Codex không build trong lúc benchmark chạy.
