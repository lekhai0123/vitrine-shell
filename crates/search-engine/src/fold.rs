//! Case and diacritic folding. Handles composed and decomposed Vietnamese.

fn base(c: char) -> char {
    match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' | 'ǎ' | '\u{1EA0}'..='\u{1EB7}' => 'a',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | '\u{1EB8}'..='\u{1EC7}' => 'e',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | '\u{1EC8}'..='\u{1ECB}' => 'i',
        'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'ơ' | '\u{1ECC}'..='\u{1EE3}' => 'o',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ư' | '\u{1EE4}'..='\u{1EF1}' => 'u',
        'ý' | 'ÿ' | 'ŷ' | '\u{1EF2}'..='\u{1EF9}' => 'y',
        'đ' | 'ð' | 'ď' => 'd',
        'ç' | 'ć' | 'ĉ' | 'č' => 'c',
        'ñ' | 'ń' | 'ň' => 'n',
        'ś' | 'š' | 'ş' => 's',
        'ź' | 'ż' | 'ž' => 'z',
        'ł' => 'l',
        // Row separator of the index blob.
        '\n' => ' ',
        c => c,
    }
}

pub fn fold_into(s: &str, out: &mut String) {
    for c in s.chars() {
        if c.is_ascii() {
            out.push(base(c.to_ascii_lowercase()));
        } else if !('\u{300}'..='\u{36F}').contains(&c) {
            c.to_lowercase().filter(|l| !('\u{300}'..='\u{36F}').contains(l)).for_each(|l| out.push(base(l)));
        }
    }
}

pub fn fold(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    fold_into(s, &mut o);
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vietnamese() {
        assert_eq!(fold("Báo cáo ĐỒ ÁN tốt nghiệp"), "bao cao do an tot nghiep");
        assert_eq!(fold("Nguyễn Thị Ướt Ỹ"), "nguyen thi uot y");
        // Every precomposed Vietnamese letter must land on ASCII.
        for c in ('\u{1EA0}'..='\u{1EF9}').chain("ĂÂĐÊÔƠƯăâđêôơưÀÁÃÈÉÌÍÒÓÕÙÚÝĨŨ".chars()) {
            assert!(fold(&c.to_string()).is_ascii(), "{c}");
        }
    }
    #[test]
    fn decomposed_equals_composed() {
        assert_eq!(fold("Vie\u{0302}\u{0323}t"), fold("Việt"));
    }
    #[test]
    fn other_scripts_survive() {
        assert_eq!(fold("資料 Пример"), "資料 пример");
    }
}
