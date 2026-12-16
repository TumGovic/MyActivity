/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lang {
    #[default]
    En,
    Ru,
}
impl Lang {
    pub fn pick<'a>(self, en: &'a str, ru: &'a str) -> &'a str {
        match self {
            Self::En => en,
            Self::Ru => ru,
        }
    }
}
pub fn backend(lang: Lang, raw: &str) -> String {
    if lang == Lang::En {
        return raw.chars().filter(|c| !c.is_control()).collect();
    }
    let raw = raw.trim();
    let groups:&[(&[&str],&str)]=&[
        (&["Set the Discord Application ID","Set the Application ID"],"Укажите ID приложения в разделе «Аккаунт Discord»."),
        (&["Authorization cancelled","Setup was closed"],"Авторизация отменена. Для повтора выберите «Запустить один раз»."),
        (&["Discord signed in to a different account"],"Вход выполнен под другим аккаунтом. Чтобы сменить аккаунт, выберите «Перепривязать Discord»."),
        (&["Discord did not complete approval"],"Discord не подтвердил доступ. Разрешите вход в Discord или проверьте ID приложения."),
        (&["Discord approval timed out"],"Время подтверждения истекло. Оставьте Phoenix открытым, разрешите доступ в Discord и повторите."),
        (&["Discord could not exchange"],"Discord не обменял код авторизации. Проверьте Public Client и адрес перенаправления в Developer Portal."),
        (&["Discord could not renew","Discord did not start with the saved","Windows could not open the saved","Saved Discord access has no","Saved authorization is invalid"],"Сохранённый доступ не сработал. Выберите «Перепривязать Discord»."),
        (&["Discord did not provide a renewable authorization"],"Discord не выдал разрешение, которое можно обновлять. Перепривяжите аккаунт и повторите."),
        (&["Discord did not connect after authorization"],"После авторизации Discord не подключился. Проверьте сеть и повторите."),
        (&["Discord did not provide a verified account","Discord lost its verified connection","The SDK could not use Discord authorization"],"Не удалось подтвердить аккаунт Discord. Откройте Phoenix заново и повторите."),
        (&["Discord sign-in did not finish","Could not start Discord authorization","Discord did not finish starting","MyActivity stopped before Discord was ready"],"Вход в Discord не завершился. Откройте Discord через Sunbird и повторите."),
        (&["Discord stopped responding"],"Discord перестал отвечать. Если это повторится, перепривяжите аккаунт."),
        (&["Discord could not reset the local connection"],"Не удалось сбросить соединение с Discord. Перезапустите MyActivity."),
        (&["Link Discord in the MyActivity menu first"],"Сначала привяжите Discord через меню MyActivity."),
        (&["The helper did not see Game Signal","Open Discord through Sunbird and enable","The Sunbird storage folder is missing"],"Откройте Discord через Sunbird и включите MyActivity Game Signal."),
        (&["Open Discord through Sunbird once"],"Один раз откройте Discord через Sunbird, затем полностью закройте Phoenix и повторите."),
        (&["Exit Discord Phoenix completely"],"Полностью закройте Discord Phoenix, в том числе через значок в трее, и повторите."),
        (&["A different MyActivityGameSignal.js"],"Уже есть другой MyActivityGameSignal.js или папка плагина. Ничего не перезаписано."),
        (&["Could not verify the installed Sunbird plugin"],"Не удалось проверить установленный плагин Sunbird."),
        (&["Windows could not check whether Discord Phoenix is open"],"Не удалось проверить, запущен ли Discord Phoenix."),
        (&["Another shortcut or folder uses","The Startup shortcut could not be verified as"],"Не удалось подтвердить, что ярлык автозапуска принадлежит MyActivity Rust. Ничего не изменено."),
        (&["Startup needs a verified saved session"],"Для автозапуска нужен подтверждённый сохранённый вход. Остановите помощник и запустите его снова или перепривяжите Discord."),
        (&["Discord disconnected before setup finished"],"Discord отключился до конца настройки. Новый ярлык автозапуска не сохранён."),
        (&["Windows Startup is unavailable"],"Автозапуск Windows недоступен для этой учётной записи."),
        (&["Windows could not verify the new Startup","Windows could not verify or manage","The Startup shortcut move could not"],"Windows не смогла проверить ярлык автозапуска. Повторите после проверки папки автозапуска."),
        (&["Backup directory is unavailable"],"Папка резервных копий недоступна."),
        (&["The destination changed","Missing install directory"],"Не удалось установить файл без замены существующего. Проверьте папку и повторите."),
        (&["Stop this MyActivity helper before changing"],"Перед изменением ID приложения остановите помощник через меню MyActivity."),
        (&["Another MyActivity helper is running","Stop the other MyActivity helper","A MyActivity helper is already active"],"Уже работает другой экземпляр MyActivity. Остановите его через его собственное меню и повторите."),
        (&["A MyActivity helper is still closing","The helper is still stopping"],"Помощник ещё завершает работу. Подождите и повторите."),
        (&["Windows could not update the MyActivity helper controls","Windows could not verify the MyActivity helper controls","Windows could not initialize the MyActivity helper controls","Windows could not reserve an exclusive"],"Windows не смогла открыть управление помощником MyActivity. Закройте приложение и повторите."),
        (&["Windows could not start the MyActivity helper","The MyActivity helper could not receive","The MyActivity helper could not report","The MyActivity helper did not start","MyActivity could not start"],"Не удалось запустить помощник MyActivity. Закройте приложение и повторите."),
        (&["The MyActivity helper could not confirm approval","The MyActivity helper did not confirm"],"Помощник не подтвердил вход в Discord. Повторите авторизацию."),
        (&["Account settings changed","Discord account settings changed","MyActivity settings changed"],"Настройки изменились. Откройте меню заново и повторите."),
        (&["MyActivity settings are invalid"],"Не удалось прочитать настройки MyActivity. Переместите profile.json в безопасное место и повторите."),
        (&["MyActivity settings are busy"],"Настройки заняты. Закройте другие окна настроек и повторите."),
        (&["The saved language preference is invalid"],"Сохранённая настройка языка недействительна."),
        (&["Windows could not encrypt","Could not finish saving authorization"],"Не удалось сохранить зашифрованный доступ. Откройте MyActivity и перепривяжите Discord."),
        (&["A MyActivity folder is not an ordinary","A local MyActivity file","Could not create the MyActivity settings","Could not prepare the MyActivity settings","Could not save MyActivity settings","Could not replace the MyActivity settings","Could not reserve a temporary MyActivity settings"],"Windows не смогла безопасно открыть или сохранить настройки MyActivity. Проверьте папку приложения и повторите."),
        (&["Windows local app data is unavailable","The current Windows user's app data is unavailable"],"Windows не предоставила доступ к папке данных текущего пользователя."),
        (&["The MyActivity executable path","Missing executable parent","Windows System32 is unavailable"],"Не удалось найти папку MyActivity или системную папку Windows."),
        (&["This build has no bundled Discord SDK","The bundled MyActivity runtime is not valid"],"В этой сборке отсутствует или повреждён Discord SDK. Используйте полный MyActivity.exe."),
        (&["A MyActivity runtime file is damaged","The MyActivity Rust runtime folder is not an ordinary"],"Повреждены файлы среды MyActivity. Закройте приложение, переместите его папку Rust runtime и повторите."),
        (&["Windows could not create the MyActivity Rust runtime","Windows could not extract the included","Windows could not create a temporary runtime"],"Windows не смогла подготовить файлы среды MyActivity. Проверьте доступ к папке приложения."),
        (&["Could not load an native runtime library","Could not load a native runtime library","The native runtime","The Discord SDK scope smoke","The authorization interface is unavailable","The offline SDK probe unexpectedly"],"Не удалось проверить или загрузить Discord SDK. Попробуйте полный MyActivity.exe."),
        (&["This command is reserved","Open MyActivity.exe without arguments","Windows Startup uses a separate"],"Откройте MyActivity.exe без параметров, чтобы воспользоваться меню."),
        (&["Close MyActivity and try again"],"Закройте MyActivity и повторите."),
    ];
    groups
        .iter()
        .find_map(|(keys, translated)| {
            keys.iter()
                .any(|key| raw.starts_with(key))
                .then_some(*translated)
        })
        .unwrap_or("Не удалось выполнить действие. Проверьте настройки MyActivity и повторите.")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn russian_translates_and_does_not_echo_unknown() {
        assert!(backend(Lang::Ru, "Authorization cancelled.").starts_with("Авторизация отменена."));
        assert!(backend(
            Lang::Ru,
            "Discord could not renew saved access. Choose Relink Discord."
        )
        .contains("Перепривязать"));
        assert!(!backend(Lang::Ru, "Unexpected detail / secret").contains("secret"));
    }
    #[test]
    fn english_keeps_curated_messages_plain() {
        assert_eq!(Lang::default(), Lang::En);
        assert_eq!(Lang::Ru.pick("English", "Русский"), "Русский");
        assert_eq!(backend(Lang::En, "Check Phoenix."), "Check Phoenix.");
        assert_eq!(backend(Lang::En, "a\nb"), "ab");
    }
}
