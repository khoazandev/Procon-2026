---
name: hex-bench
description: Chạy và đọc gate A/B của HEXUDON (tools/bench/gate.sh, live-smoke.sh, gatesum.py). Dùng khi cần chứng minh một bản build ứng viên không tệ hơn bản gốc trước khi nhận thay đổi.
---

# hex-bench

## Khi nào chạy gate

Sau khi `rust_v2/build.ps1 -Test` đạt và có một bản build ứng viên (CAND) cần so với bản gốc (BASE). Gate không dùng để thăm dò ý tưởng mới.

## Lệnh

```bash
# test bộ phân tích
python -I tools/bench/test_gatesum.py

# gate A/B, từng map, dừng sớm khi mất brand (6 map VN mock rồi 15 map JP)
BASE_EXE=<base.exe> CAND_EXE=<cand.exe> OUT=<thư-mục-kết-quả> \
  [BASE_FLAGS=HEXUDON_A,HEXUDON_B] [CAND_FLAGS=...] [BUDGET=10] [THREADS=16] \
  [VN="Veasy1 ..."] [JP="final_m1 ..."] bash tools/bench/gate.sh

# smoke chế độ live (serve cục bộ + play), có thể kèm engine ngoài
EXE=<exe> CONFIG=<live-map.json> OUT=<thư-mục> TAG=<tên> \
  [FLAGS=HEXUDON_A,...] [ENGINE=<engine.exe>] bash tools/bench/live-smoke.sh
```

Xem một lần chạy đang dở: `python -I tools/bench/gatesum.py <OUT>`.

## Đọc `gatesum.py`

Mỗi dòng: `map  base U/D/N  cand U/D/N  d=...`. U = số brand khác nhau, D = số brand theo ngày, N = số udon, `d` = udon cand trừ base. `BRAND LOSS` nghĩa là cand thấp hơn base ở U hoặc D. Dòng cuối là tổng udon cộng dồn.

Mã thoát: `0` đạt cho đến hiện tại; `1` tổng udon cand dưới 99,5 % của base (chỉ kiểm tra sau map cuối); `2` mất brand trên ít nhất một map.

## Quy tắc dừng sớm

- Mất brand trên một map: `gate.sh` tự chạy lại cả hai phía một lần (file `-r2`, bản chạy lại được ưu tiên). Vẫn mất thì map thất bại và gate dừng. Dừng, chẩn đoán, đừng chạy tiếp các map còn lại.
- Tổng udon cand dưới 99,5 % của base ở cuối lần chạy: lần chạy thất bại.
- `BUDGET` ngắn (ví dụ 1 s) dao động mạnh: chỉ dùng thử đường ống, không dùng để kết luận.

## Không build trong lúc gate chạy

Build hoặc test cùng lúc làm CPU tranh chấp và làm sai kết quả. Chờ gate xong. Áp dụng cả cho Codex. Chỉ kill process do chính mình khởi động.
