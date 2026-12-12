> [!IMPORTANT]
> **本仓库是 [Pebble-Web](https://github.com/QingJ01/Pebble-Web) 的 Fork**

## 定制改动点

- 服务只监听 `127.0.0.1`
- 未设置 `PEBBLE_PASSWORD` 时免密码，前端启动自动领取会话，不显示登录页
- 新增 `bing` 翻译 provider，免密钥
- `translate_config` 迁移至 v21，`provider_type` 允许 `bing`
- 网页图标取自桌面端应用图标
- 打开或切回页面时自动同步一次，60 秒内不重复触发
- 附 Windows 启动脚本 `start.cmd`，日志写入 `logs/`
