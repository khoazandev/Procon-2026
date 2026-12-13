---
name: two-pc
description: Thiết lập máy thứ hai (worker HEX và engine ngoài) cho HEXUDON. Dùng khi chuẩn bị chạy cụm 2 máy, kiểm tra tường lửa, đồng bộ bằng pc2-sync.ps1.
---

# two-pc

Luật thi cho phép tối đa 2 máy, mỗi máy khoảng 16 luồng.

## Máy 2

- Checkout repo này, có `tools/contest/contest.local.json` riêng (`exe`, `engine_exe`, `token_file` đúng đường dẫn trên máy đó).
- Chạy worker HEX nối về máy 1: `hexudon worker --connect <PC1>:9737`.
- Tùy chọn, chạy thêm worker của engine ngoài (cổng 39370). Hai worker không giành CPU: engine chạy trước mỗi ngày, HEX chỉ sửa sau.

## Cổng và tường lửa

- 9737: máy 1 lắng nghe (`-ClusterBind 0.0.0.0:9737`), worker HEX của máy 2 nối vào.
- 39370: máy 2 lắng nghe worker engine ngoài, máy 1 nối vào (`-Peer <IP máy 2>:39370/<luồng>/<offset>`).
- Mở hai cổng này trên đúng máy lắng nghe bằng luật tường lửa tạm thời, và gỡ sau khi thi.

## Token

Cả hai máy dùng cùng nội dung `token_file`, đặt trong `.secrets/` (gitignored). Không commit, không in ra log.

## `pc2-sync.ps1`

`start-contest.ps1` (qua `THI.bat`) chép `pc2-sync.ps1` và `pc2-workers.cmd` sang máy 2 qua SSH và chạy `pc2-sync.ps1 -Pc1 <IP máy 1>`. Script khởi động lại hai worker khi IP máy 1 đổi hoặc thiếu worker, rồi in `PC2 OK: connect=... workers=...`. Chạy tay trên máy 2:

```
powershell -NoProfile -ExecutionPolicy Bypass -File tools\contest\pc2-sync.ps1 -Pc1 <IP máy 1>
```

## Kiểm tra

- Máy 1 có dòng kết nối cụm khi trận bắt đầu; máy 2 không trả lời trong 1 s thì trận chạy một máy (không lỗi).
- Chỉ kill worker do mình khởi động trên máy 2.
