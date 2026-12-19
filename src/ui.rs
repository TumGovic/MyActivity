/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
use crate::i18n::Lang;
use crate::issue::Fault;
use crate::model::{parse_id, Backend, Install, Mode, Running, Stage, Status};
use crate::terminal::Ui;
use anyhow::Result;

fn install(ui: &Ui, s: Install) -> &'static str {
    match s {
        Install::Ready => ui.t("On", "Вкл."),
        Install::Missing => ui.t("Off", "Выкл."),
        Install::Conflict => ui.t("Conflict", "Конфликт"),
        Install::Unavailable => ui.t("Unavailable", "Недоступно"),
    }
}
fn running(ui: &Ui, s: Running) -> &'static str {
    match s {
        Running::Stopped => ui.t("Stopped", "Остановлен"),
        Running::Waiting => ui.t("Waiting", "Ожидание"),
        Running::Ready => ui.t("Running", "Работает"),
        Running::Stopping => ui.t("Stopping", "Остановка"),
        Running::Other => ui.t("Another copy is running", "Работает другая копия"),
    }
}
fn retry<T>(ui: &Ui, title: &str, mut work: impl FnMut() -> Result<T>) -> Result<Option<T>> {
    loop {
        match work() {
            Ok(v) => return Ok(Some(v)),
            Err(e) => {
                if ui.choose(
                    title,
                    &ui.error(&e.to_string()),
                    &[ui.t("Retry", "Повторить"), ui.t("Back", "Назад")],
                    0,
                )? != Some(0)
                {
                    return Ok(None);
                }
            }
        }
    }
}
fn available(ui: &Ui, b: &mut dyn Backend) -> Result<bool> {
    let s = b.home()?.worker;
    if matches!(s, Running::Stopped) {
        return Ok(true);
    }
    ui.pause(
        ui.t("Helper already active", "Помощник уже запущен"),
        if matches!(s, Running::Other) {
            ui.t(
                "Stop the other copy from its own menu before starting this one.",
                "Остановите другую копию из её меню, прежде чем запускать эту.",
            )
        } else {
            ui.t(
                "Choose Stop helper from Home before starting a new session.",
                "Сначала выберите «Остановить помощник» в главном меню.",
            )
        },
    )?;
    Ok(false)
}
fn launch(ui: &Ui, b: &mut dyn Backend, title: &str, mode: Mode) -> Result<Option<bool>> {
    loop {
        let mut persisted = false;
        let mut cancelled = false;
        let result = ui.progress(|show| {
            let ready = b.launch(mode, &mut |stage| {
                let text = ui.t(
                    stage.text(),
                    match stage {
                        Stage::Waiting => "Ожидаем Phoenix и Game Signal.",
                        Stage::Approve => "Подтвердите подключение в Discord.",
                        Stage::Exchange => "Завершаем вход в Discord.",
                        Stage::Refresh => "Проверяем сохранённый доступ к Discord.",
                        Stage::Retry => "Временная ошибка подключения. Скоро повторим.",
                        Stage::Connect => "Подключаемся к Discord.",
                        Stage::Ready => "Discord готов.",
                    },
                );
                let go = show(text);
                cancelled |= !go;
                go
            })?;
            persisted = ready.persisted;
            Ok(true)
        });
        if cancelled {
            return Ok(None);
        }
        match result {
            Ok(_) => return Ok(Some(persisted)),
            Err(e) => {
                let issue = Fault::issue_in(&e);
                let detail =
                    issue.map_or_else(|| ui.error(&e.to_string()), |i| i.text(ui.lang).into());
                let relink = mode == Mode::Linked && issue.is_some_and(|i| i.relink());
                let action = if relink {
                    ui.t("Relink Discord", "Перепривязать Discord")
                } else {
                    ui.t("Retry", "Повторить")
                };
                if ui.choose(title, &detail, &[action, ui.t("Back", "Назад")], 0)? != Some(0) {
                    return Ok(None);
                }
                if relink {
                    return save_access(ui, b, action);
                }
                if !available(ui, b)? {
                    return Ok(None);
                }
            }
        }
    }
}
fn edit_id(ui: &Ui, b: &mut dyn Backend) -> Result<bool> {
    let mut profile = b.home()?.profile;
    loop {
        let prompt = if profile.app_id == 0 {
            ui.t(
                "Your Application ID (Enter goes back): ",
                "Ваш Application ID (Enter — назад): ",
            )
            .to_owned()
        } else {
            format!(
                "{} [{}]: ",
                ui.t(
                    "Your Application ID; Enter keeps it",
                    "Ваш Application ID; Enter — оставить"
                ),
                profile.app_id
            )
        };
        let Some(s) = ui.prompt(
            ui.t("Discord Application ID", "Application ID в Discord"),
            &format!(
                "{}\n{prompt}",
                ui.t(
                    "Use your own application from https://discord.com/developers/applications",
                    "Используйте своё приложение: https://discord.com/developers/applications"
                )
            ),
        )?
        else {
            return Ok(profile.app_id != 0);
        };
        if s.is_empty() || matches!(s.to_lowercase().as_str(), "back" | "назад") {
            return Ok(profile.app_id != 0);
        }
        let Some(id) = parse_id(&s) else {
            ui.pause(
                ui.t("Invalid Application ID", "Неверный Application ID"),
                ui.t(
                    "Enter the numeric Application ID of your own Discord application.",
                    "Введите числовой Application ID своего приложения Discord.",
                ),
            )?;
            continue;
        };
        if id == profile.app_id {
            return Ok(true);
        }
        if profile.app_id != 0
            && !ui.confirm(
                ui.t("Change Application ID", "Изменить Application ID"),
                ui.t(
                    "This clears the current account binding. You can link Discord again.",
                    "Текущая привязка будет сброшена. Вы сможете снова привязать Discord.",
                ),
            )?
        {
            return Ok(true);
        }
        profile.app_id = id;
        profile.user_id = None;
        b.save_settings(&profile)?;
        return Ok(true);
    }
}
fn ensure_id(ui: &Ui, b: &mut dyn Backend) -> Result<bool> {
    if b.home()?.profile.app_id != 0 {
        Ok(true)
    } else {
        edit_id(ui, b)
    }
}
fn consent(ui: &Ui, remember: bool) -> Result<bool> {
    let detail=ui.t("Allow MyActivity to automatically change availability on your own Discord account based on your game, display and inactivity rules?","Разрешить MyActivity автоматически менять статус вашего аккаунта Discord по правилам игры, экрана и бездействия?");
    let save = if remember {
        ui.t(
            "Access will be encrypted on this PC.",
            "Доступ будет сохранён на этом ПК в зашифрованном виде.",
        )
    } else {
        ui.t(
            "Access will not be saved for this session.",
            "Для этого сеанса доступ не сохраняется.",
        )
    };
    Ok(ui.confirm(
        ui.t("Discord authorization", "Авторизация Discord"),
        &format!("{detail}\n{save}"),
    )?)
}
fn language(ui: &mut Ui, b: &mut dyn Backend) -> Result<()> {
    let which = if ui.lang == Lang::Ru { 1 } else { 0 };
    if let Some(i) = ui.choose(
        "Language / Язык",
        "",
        &["English", "Русский", "Back / Назад"],
        which,
    )? {
        if i < 2 {
            let found = if i == 0 { Lang::En } else { Lang::Ru };
            if found != ui.lang {
                b.set_locale(found)?;
                ui.lang = found;
            }
        }
    }
    Ok(())
}

fn rule(ui: &Ui, s: Option<Status>, active: bool) -> &'static str {
    s.map_or(
        if active {
            ui.t("Restore previous", "Вернуть предыдущий")
        } else {
            ui.t("Disabled", "Отключено")
        },
        |v| match v {
            Status::Online => ui.t("Online", "В сети"),
            Status::Idle => ui.t("Idle", "Неактивен"),
            Status::Dnd => ui.t("Do Not Disturb", "Не беспокоить"),
            Status::Invisible => ui.t("Invisible (offline)", "Невидимый (не в сети)"),
        },
    )
}
fn rules(ui: &Ui, b: &mut dyn Backend) -> Result<()> {
    let mut p = b.home()?.profile;
    loop {
        let labels = [
            format!("{:<17} {}", ui.t("Game", "Игра"), rule(ui, p.game, false)),
            format!(
                "{:<17} {}",
                ui.t("Display off", "Экран выключен"),
                rule(ui, p.display_off, false)
            ),
            format!(
                "{:<17} {}",
                ui.t("Inactive", "Бездействие"),
                rule(ui, p.inactivity, false)
            ),
            format!(
                "{:<17} {}",
                ui.t("Active again", "Снова активен"),
                rule(ui, p.active, true)
            ),
            format!(
                "{}   {} {}",
                ui.t("Idle threshold", "Порог бездействия"),
                p.minutes,
                ui.t("min", "мин")
            ),
            ui.t("Save", "Сохранить").into(),
            ui.t("Back", "Назад").into(),
        ];
        let labels: Vec<_> = labels.iter().map(String::as_str).collect();
        match ui.choose(
            ui.t("Status rules", "Правила статуса"),
            ui.t(
                "Display off takes priority, then inactivity, then games.",
                "Сначала учитывается выключенный экран, затем бездействие, затем игра.",
            ),
            &labels,
            0,
        )? {
            Some(i @ 0..=3) => {
                let field = match i {
                    0 => &mut p.game,
                    1 => &mut p.display_off,
                    2 => &mut p.inactivity,
                    _ => &mut p.active,
                };
                let choices = [
                    None,
                    Some(Status::Online),
                    Some(Status::Idle),
                    Some(Status::Dnd),
                    Some(Status::Invisible),
                ];
                let names: Vec<_> = choices.iter().map(|&s| rule(ui, s, i == 3)).collect();
                let selected = choices.iter().position(|v| v == field).unwrap_or(0);
                if let Some(j) = ui.choose(
                    ui.t("Choose a status", "Выберите статус"),
                    "",
                    &names,
                    selected,
                )? {
                    *field = choices[j];
                }
            }
            Some(4) => {
                if let Some(s) = ui.prompt(
                    ui.t("Idle threshold", "Порог бездействия"),
                    "Minutes without input (1–1440); Enter keeps it: ",
                )? {
                    if !s.is_empty() {
                        match s.parse::<u16>().ok().filter(|n| (1..=1440).contains(n)) {
                            Some(n) => p.minutes = n,
                            None => ui.pause(
                                ui.t("Idle threshold", "Порог бездействия"),
                                ui.t(
                                    "Enter a whole number from 1 to 1440.",
                                    "Введите целое число от 1 до 1440.",
                                ),
                            )?,
                        }
                    }
                }
            }
            Some(5) => {
                b.save_settings(&p)?;
                let running = matches!(b.home()?.worker, Running::Ready | Running::Waiting);
                ui.pause(
                    ui.t("Status rules", "Правила статуса"),
                    if running {
                        ui.t(
                            "Rules saved. Restart this helper to apply them.",
                            "Правила сохранены. Перезапустите помощник, чтобы применить их.",
                        )
                    } else {
                        ui.t("Rules saved.", "Правила сохранены.")
                    },
                )?;
                return Ok(());
            }
            _ => return Ok(()),
        }
    }
}
fn setup(ui: &Ui, b: &mut dyn Backend) -> Result<()> {
    if !available(ui, b)? {
        return Ok(());
    }
    if !ensure_id(ui, b)? {
        return Ok(());
    }
    if retry(
        ui,
        ui.t("Install Sunbird plugin", "Установка плагина Sunbird"),
        || b.install_plugin(),
    )?
    .is_none()
    {
        return Ok(());
    }
    loop {
        if b.phoenix_ready()? {
            break;
        }
        if ui.choose(
            ui.t("Open Phoenix", "Откройте Phoenix"),
            ui.t("Open Discord through Sunbird. In Sunbird > Plugins, enable MyActivity Game Signal.", "Откройте Discord через Sunbird. В Sunbird → Плагины включите MyActivity Game Signal."),
            &[ui.t("Check again", "Проверить снова"), ui.t("Back", "Назад")],
            0,
        )? != Some(0)
        {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    let startup=ui.confirm(ui.t("Start with Windows?", "Запускать вместе с Windows?"),ui.t("Yes saves your Discord authorization encrypted for this Windows user. No runs this session only.", "«Да» сохраняет доступ к Discord в зашифрованном виде для этого пользователя Windows. «Нет» запускает помощник только на этот сеанс."))?;
    if !consent(ui, startup)? {
        return Ok(());
    }
    let Some(persisted) = launch(
        ui,
        b,
        ui.t("Automatic setup", "Автоматическая настройка"),
        if startup {
            Mode::Connect
        } else {
            Mode::Temporary
        },
    )?
    else {
        return Ok(());
    };
    if startup {
        if !persisted {
            ui.pause(
                ui.t("Windows Startup", "Автозагрузка Windows"),
                ui.t(
                    "Discord access was not saved. Startup stays unchanged.",
                    "Доступ к Discord не сохранён. Автозагрузка не изменена.",
                ),
            )?;
            return Ok(());
        }
        if retry(
            ui,
            ui.t("Enable Windows Startup", "Включение автозагрузки"),
            || b.startup(true),
        )?
        .is_none()
        {
            return Ok(());
        }
    }
    ui.pause(
        ui.t("Setup complete", "Настройка завершена"),
        if startup {
            ui.t(
                "MyActivity is running. It will start with Windows.",
                "MyActivity работает и будет запускаться вместе с Windows.",
            )
        } else {
            ui.t(
                "MyActivity is running for this session. Startup was not changed.",
                "MyActivity работает в этом сеансе. Автозагрузка не изменена.",
            )
        },
    )
    .map_err(Into::into)
}
fn startup(ui: &Ui, b: &mut dyn Backend) -> Result<()> {
    let h = b.home()?;
    match h.startup {
        Install::Ready => {
            if ui.confirm(
                ui.t("Windows Startup", "Автозагрузка Windows"),
                ui.t(
                    "Turn off automatic background launch? The current session will keep running.",
                    "Отключить автозапуск? Текущий сеанс продолжит работать.",
                ),
            )? {
                let _ = retry(
                    ui,
                    ui.t("Disable Windows Startup", "Отключение автозагрузки"),
                    || b.startup(false),
                )?;
            }
        }
        Install::Conflict => ui.pause(
            ui.t("Windows Startup", "Автозагрузка Windows"),
            ui.t(
                "Another shortcut uses the MyActivity name. Nothing was changed.",
                "Имя MyActivity занято другим ярлыком. Ничего не изменилось.",
            ),
        )?,
        Install::Unavailable => ui.pause(
            ui.t("Windows Startup", "Автозагрузка Windows"),
            ui.t(
                "Windows could not verify the Startup shortcut.",
                "Не удалось проверить ярлык автозагрузки.",
            ),
        )?,
        Install::Missing => {
            if !h.has_grant {
                ui.pause(
                    ui.t("Windows Startup", "Автозагрузка Windows"),
                    ui.t(
                        "Link Discord and save access under Discord account first.",
                        "Сначала привяжите Discord и сохраните доступ в разделе «Аккаунт Discord».",
                    ),
                )?;
                return Ok(());
            }
            if !ui.confirm(
                ui.t("Windows Startup", "Автозагрузка Windows"),
                ui.t(
                    "Start MyActivity automatically at Windows sign-in?",
                    "Запускать MyActivity при входе в Windows?",
                ),
            )? {
                return Ok(());
            }
            if !matches!(h.worker, Running::Ready)
                && (!available(ui, b)?
                    || launch(
                        ui,
                        b,
                        ui.t("Verify saved access", "Проверка сохранённого доступа"),
                        Mode::Linked,
                    )? != Some(true))
            {
                return Ok(());
            }
            let _ = retry(
                ui,
                ui.t("Enable Windows Startup", "Включение автозагрузки"),
                || b.startup(true),
            )?;
        }
    }
    Ok(())
}
fn save_access(ui: &Ui, b: &mut dyn Backend, title: &str) -> Result<Option<bool>> {
    if !available(ui, b)? || !consent(ui, true)? || !ensure_id(ui, b)? {
        return Ok(None);
    }
    let mode = if b.home()?.profile.user_id.is_some() {
        Mode::Relink
    } else {
        Mode::Connect
    };
    launch(ui, b, title, mode)
}

fn account(ui: &Ui, b: &mut dyn Backend) -> Result<()> {
    loop {
        let h = b.home()?;
        let link = if h.has_grant || h.profile.user_id.is_some() {
            ui.t("Relink Discord", "Перепривязать Discord")
        } else {
            ui.t("Link Discord", "Привязать Discord")
        };
        let id = if h.profile.app_id == 0 {
            ui.t("Not configured", "Не настроен").into()
        } else {
            h.profile.app_id.to_string()
        };
        let detail = format!(
            "Application ID: {id}\n{}: {}",
            ui.t("Account", "Аккаунт"),
            if h.has_grant {
                ui.t("Linked on this PC", "Привязан на этом ПК")
            } else {
                ui.t("Not linked", "Не привязан")
            }
        );
        match ui.choose(
            ui.t("Discord account", "Аккаунт Discord"),
            &detail,
            &[
                link,
                ui.t("Change Application ID", "Изменить Application ID"),
                ui.t("Privacy policy", "Политика конфиденциальности"),
                ui.t("Back", "Назад"),
            ],
            0,
        )? {
            Some(0) => {
                if save_access(ui, b, link)? == Some(true) {
                    ui.pause(
                        link,
                        ui.t(
                            "Discord is linked and MyActivity is running.",
                            "Discord привязан, MyActivity работает.",
                        ),
                    )?;
                }
            }
            Some(1) => {
                edit_id(ui, b)?;
            }
            Some(2) => ui.pause(
                ui.t("Privacy policy", "Политика конфиденциальности"),
                "https://github.com/TumGovic/MyActivity/blob/main/PRIVACY.md",
            )?,
            _ => return Ok(()),
        }
    }
}

pub fn run(b: &mut dyn Backend) -> Result<()> {
    let mut ui = Ui::new();
    ui.lang = b.locale().unwrap_or(Lang::En);
    let mut welcome = false;
    loop {
        let h = match b.home() {
            Ok(h) => h,
            Err(e) => {
                if ui.choose(
                    ui.t("Needs attention", "Требуется действие"),
                    &ui.error(&e.to_string()),
                    &[ui.t("Retry", "Повторить"), ui.t("Exit", "Выход")],
                    1,
                )? == Some(0)
                {
                    continue;
                }
                return Ok(());
            }
        };
        if h.first_run && !welcome {
            welcome = true;
            b.dismiss_welcome()?;
            let choice = loop {
                match ui.choose(
                    ui.t("Welcome", "Добро пожаловать"),
                    ui.t(
                        "Configure MyActivity automatically?",
                        "Настроить MyActivity автоматически?",
                    ),
                    &[ui.t("Yes", "Да"), ui.t("No", "Нет"), "Language / Язык"],
                    1,
                )? {
                    Some(2) => language(&mut ui, b)?,
                    x => break x,
                }
            };
            if choice == Some(0) {
                if let Err(e) = setup(&ui, b) {
                    ui.pause(
                        ui.t("Automatic setup", "Автоматическая настройка"),
                        &ui.error(&e.to_string()),
                    )?;
                }
                continue;
            }
        }
        let mut status = format!(
            "{}: {}   |   {}: {}   |   Game Signal: {}",
            ui.t("Helper", "Помощник"),
            running(&ui, h.worker),
            ui.t("Windows Startup", "Автозагрузка"),
            install(&ui, h.startup),
            install(&ui, h.plugin)
        );
        if let Some(issue) = h.issue {
            status.push('\n');
            status.push_str(issue.text(ui.lang));
        }
        let helper = match h.worker {
            Running::Stopped => ui.t("Start helper", "Запустить помощник"),
            Running::Other => ui.t("Helper in another copy", "Помощник в другой копии"),
            _ => ui.t("Stop helper", "Остановить помощник"),
        };
        let response = ui.choose(
            ui.t("Home", "Главное меню"),
            &status,
            &[
                ui.t("Run once", "Запустить один раз"),
                helper,
                ui.t("Status rules", "Правила статуса"),
                ui.t("Windows Startup", "Автозагрузка Windows"),
                ui.t("Discord account", "Аккаунт Discord"),
                "Language / Язык",
                ui.t("Automatic setup", "Автоматическая настройка"),
                ui.t("Exit", "Выход"),
            ],
            0,
        )?;
        let result = (|| -> Result<()> {
            match response {
                Some(0) => {
                    if available(&ui, b)? && consent(&ui, false)? && ensure_id(&ui, b)? {
                        let _ = launch(
                            &ui,
                            b,
                            ui.t("Run once", "Запустить один раз"),
                            Mode::Temporary,
                        )?;
                    }
                }
                Some(1) => match h.worker {
                    Running::Stopped if h.has_grant => {
                        let _ = launch(
                            &ui,
                            b,
                            ui.t("Start helper", "Запустить помощник"),
                            Mode::Linked,
                        )?;
                    }
                    Running::Stopped => {
                        let action = if h.profile.user_id.is_some() {
                            ui.t("Relink Discord", "Перепривязать Discord")
                        } else {
                            ui.t("Link Discord", "Привязать Discord")
                        };
                        let detail = h.issue.map_or(
                            ui.t("Link Discord first, or choose Run once for a temporary session.", "Сначала привяжите Discord или выберите «Запустить один раз» для временного сеанса."),
                            |issue| issue.text(ui.lang),
                        );
                        if ui.choose(
                            ui.t("Start helper", "Запустить помощник"),
                            detail,
                            &[action, ui.t("Back", "Назад")],
                            0,
                        )? == Some(0)
                        {
                            let _ = save_access(&ui, b, action)?;
                        }
                    }
                    Running::Other => {
                        let _ = available(&ui, b)?;
                    }
                    _ => b.stop_worker()?,
                },
                Some(2) => rules(&ui, b)?,
                Some(3) => startup(&ui, b)?,
                Some(4) => account(&ui, b)?,
                Some(5) => language(&mut ui, b)?,
                Some(6) => setup(&ui, b)?,
                _ => {}
            }
            Ok(())
        })();
        if matches!(response, None | Some(7)) {
            return Ok(());
        }
        if let Err(e) = result {
            ui.pause(
                ui.t("Needs attention", "Требуется действие"),
                &ui.error(&e.to_string()),
            )?;
        }
    }
}
