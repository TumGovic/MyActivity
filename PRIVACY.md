# Privacy

English · [Русский](#конфиденциальность)

MyActivity uses Discord's official OAuth with PKCE and the Social SDK to change the availability status of the account that grants permission. The helper does not ask for a password, token, client secret or a manually entered Discord User ID. It verifies the account returned by the SDK and uses its User ID locally to bind saved access to that account. A single local helper status file per executable can keep a fixed failure category for the menu. It does not contain provider messages, account IDs, tokens, or activity details.

Settings, language and account binding are stored in the current Windows user's Rust-edition application data. When you choose to save access, the authorization is encrypted with Windows DPAPI for that Windows user. **Run once** does not store a new authorization. The passive plugin writes a local game-present signal and timestamps, not the game name or your Discord messages. The helper checks display power and time since last input; it does not record what you type or click. The original and last confirmed automatic status used for restoration are kept only in memory and aren't carried over to a new run.

MyActivity has no project-operated server or analytics. Discord processes authorization and status updates through its services under the [Discord Privacy Policy](https://discord.com/privacy). People who can already see your Discord availability may notice its changes. To end access, stop the helper and revoke the application in Discord's **Authorized Apps** settings. Turning off Windows Startup is a separate step and does not revoke Discord access.

This integration is not for anyone under 13 or under the applicable minimum age in their country. If you cannot accept the terms on your own, a parent or legal guardian must agree on your behalf where the terms allow it. See the [Discord Social SDK Terms](https://support-dev.discord.com/hc/en-us/articles/30225844245271-Discord-Social-SDK-Terms).

## Конфиденциальность

MyActivity использует официальный OAuth Discord с PKCE и Social SDK, чтобы менять статус только того аккаунта, который выдал разрешение. Приложение не запрашивает пароль, токен, секрет клиента или ручной ввод User ID. Оно проверяет аккаунт, который вернул SDK, и использует его User ID локально, чтобы привязать сохранённый доступ к этому аккаунту. Для отображения ошибки в меню может храниться одна категория сбоя на каждый исполняемый файл. В ней нет сообщений Discord, идентификаторов аккаунта, токенов или сведений об активности.

Настройки, язык и привязка аккаунта сохраняются в данных версии на Rust для текущего пользователя Windows. Если вы выбрали сохранение доступа, разрешение шифруется Windows DPAPI для этого пользователя. **Запустить один раз** не сохраняет новое разрешение. Пассивный плагин записывает локальный сигнал о наличии игры и метки времени, но не её название и не сообщения Discord. Помощник проверяет состояние экрана и время с последнего ввода. Он не записывает, что вы печатаете или нажимаете. Исходный и последний подтверждённый автоматический статус хранятся только в памяти и не переносятся в следующий запуск.

У MyActivity нет собственного сервера и аналитики. Авторизацию и обновления статуса обрабатывает Discord по своей [политике конфиденциальности](https://discord.com/privacy). Пользователи, которые уже могут видеть ваш статус Discord, могут заметить его изменения. Чтобы прекратить доступ, остановите помощник и отзовите разрешение в разделе **Авторизованные приложения** Discord. Автозапуск Windows отключается отдельно и сам по себе не отзывает доступ.

Интеграция не предназначена для пользователей младше 13 лет или минимального возраста, действующего в их стране. Если вы не вправе принять условия самостоятельно, за вас должен согласиться родитель или законный представитель, если это допускают условия. См. [условия Discord Social SDK](https://support-dev.discord.com/hc/en-us/articles/30225844245271-Discord-Social-SDK-Terms).
