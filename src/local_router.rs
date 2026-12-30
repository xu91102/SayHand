//! Literal, complete commands only. An utterance can never supply a path or arguments.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct App {
    pub name: &'static str,
    pub images: &'static [&'static str],
    pub launch: Option<&'static str>,
}

pub fn command(words: &str) -> Option<App> {
    let line = words.trim().trim_end_matches(['。', '.', '！', '!']).trim_end().to_ascii_lowercase();
    let line = line.strip_prefix("帮我").unwrap_or(&line).trim_start();
    let (open, name) = [("打开", true), ("启动", true), ("切换到", false), ("open ", true), ("switch to ", false)]
        .iter().find_map(|&(prefix, open)| line.strip_prefix(prefix).map(|s| (open, s.trim())))?;
    let (name, images, launch): (_, &[_], _) = match name {
        "记事本" | "notepad" => ("记事本", &["notepad.exe"], Some("notepad.exe")),
        "计算器" | "calculator" => ("计算器", &["calculatorapp.exe", "calculator.exe", "calc.exe"], Some("calc.exe")),
        "画图" | "paint" => ("画图", &["mspaint.exe"], Some("mspaint.exe")),
        "微信" | "wechat" => ("微信", &["weixin.exe", "wechat.exe"], None),
        "飞书" | "feishu" => ("飞书", &["feishu.exe"], None),
        "chrome" | "谷歌浏览器" => ("Chrome", &["chrome.exe"], None),
        "edge" => ("Edge", &["msedge.exe"], None),
        _ => return None,
    };
    Some(App { name, images, launch: launch.filter(|_| open) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_complete_commands_can_launch_an_allowlisted_app() {
        assert_eq!(command("帮我打开记事本。").unwrap().launch, Some("notepad.exe"));
        assert_eq!(command("switch to Notepad").unwrap().launch, None);
        assert_eq!(command("打开微信").unwrap().launch, None);
        for text in ["别打开微信", "打开微信发给他", "打开记事本，然后写信", "open calc.exe /x", "open c:\\tool", "open Chrome & exit", "打开记事本\n打开画图"] {
            assert!(command(text).is_none(), "{text}");
        }
    }
}
