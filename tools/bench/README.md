# Công cụ benchmark (gate A/B)

Mục đích: chứng minh một bản build ứng viên (CAND) giữ nguyên hành vi thi đấu so với bản gốc (BASE).
Không dùng cho nghiên cứu mới. Chỉ stdlib Python và bash.

## Ba lệnh

```bash
# 1. Test bộ phân tích
python -I tools/bench/test_gatesum.py

# 2. Gate A/B, từng map, dừng sớm chỉ khi mất brand (6 map VN mock rồi 15 map JP)
BASE_EXE=<base.exe> CAND_EXE=<cand.exe> OUT=<thư-mục-kết-quả> \
  [BASE_FLAGS=HEXUDON_A,HEXUDON_B] [CAND_FLAGS=...] [BUDGET=10] [THREADS=16] \
  [VN="Veasy1 ..."] [JP="final_m1 ..."] bash tools/bench/gate.sh

# 3. Smoke chế độ live (serve cục bộ + play), có thể kèm engine ngoài
EXE=<exe> CONFIG=<live-map.json> OUT=<thư-mục> TAG=<tên> \
  [FLAGS=HEXUDON_A,...] [ENGINE=<engine.exe>] bash tools/bench/live-smoke.sh
```

Tóm tắt một lần chạy đang dở: `python -I tools/bench/gatesum.py <OUT>`.

## Đọc bảng

Mỗi dòng: `map  base U/D/N  cand U/D/N  d=...` với U = số brand khác nhau, D = số brand theo ngày,
N = số udon. `d` là chênh lệch udon (cand trừ base). `BRAND LOSS` nghĩa là cand thấp hơn base ở U hoặc D.
Dòng cuối là tổng udon cộng dồn.

## Mã thoát của gatesum.py

- `0`: đạt cho đến hiện tại.
- `1`: tổng udon cand thấp hơn 99,5 % tổng udon base. Tiêu chí này tính cho cả lần chạy: `gate.sh` chỉ kiểm tra sau map cuối, không dừng sớm vì nó.
- `2`: mất brand trên ít nhất một map. `gate.sh` tự chạy lại cả hai phía một lần (file `-r2`, bản chạy lại được ưu tiên).

## Quy tắc

Không build hoặc test trong lúc gate đang chạy: CPU bị tranh chấp làm sai kết quả.
Với ngân sách ngắn (ví dụ `BUDGET=1`) kết quả dao động, nên chỉ dùng để thử đường ống, không để kết luận.
