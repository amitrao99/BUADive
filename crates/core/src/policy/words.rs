//! Reading untrusted labels. Everything here can only make a decision stricter.

use std::collections::HashSet;
use std::sync::LazyLock;

use crate::sanitize::{is_combining_mark, is_hidden};

/// Words and joined phrases that suggest an action with consequences.
const CONSEQUENTIAL: &str = "
    send sends sending resend sendall delete deletes deleting deletion remove removes removing
    removal erase erasing wipe destroy discard trash empty emptytrash movetotrash purge shred
    format overwrite replace reset factoryreset revert restore uninstall install installs
    installing installation installnow upgrade update updatenow download pay pays paying payment
    paynow buy buynow purchase order placeorder checkout subscribe unsubscribe donate transfer
    withdraw deposit refund charge bid confirm confirmation authorize authorise authorization
    authorisation authenticate allow allowall grant approve accept acceptall agree permit enable
    disable trust sign signin signout signoff signup login logon logout logoff register publish
    post tweet share upload submit run execute launch shutdown restart reboot poweroff kill
    terminate forcequit merge deploy push commit release unlock reveal export invite block
    unblock report ban revoke leave unfriend unfollow disconnect unlink print call dial password
    clearhistory cleardata clearbrowsingdata clearcache closeaccount deactivate activate encrypt
    decrypt

    senden absenden abschicken verschicken versenden löschen entfernen verwerfen leeren
    papierkorb installieren deinstallieren aktualisieren bezahlen zahlen zahlung kaufen
    jetztkaufen bestellen abonnieren kündigen spenden überweisen überweisung bestätigen erlauben
    zulassen genehmigen autorisieren akzeptieren annehmen zustimmen anmelden abmelden einloggen
    ausloggen registrieren veröffentlichen teilen freigeben hochladen herunterladen einreichen
    übermitteln ausführen starten herunterfahren neustarten zurücksetzen überschreiben ersetzen
    formatieren aktivieren deaktivieren vernichten widerrufen blockieren melden entsperren
    drucken anrufen passwort kennwort verlassen einladen

    envoyer supprimer effacer retirer jeter vider corbeille installer désinstaller mettreàjour
    payer paiement acheter commander abonner sabonner désabonner transférer virer virement
    confirmer autoriser accepter approuver consentir connecter seconnecter déconnecter
    sedéconnecter inscrire sinscrire publier partager téléverser télécharger soumettre exécuter
    lancer éteindre redémarrer réinitialiser écraser remplacer formater activer désactiver
    valider détruire révoquer bloquer signaler déverrouiller imprimer appeler motdepasse inviter

    enviar eliminar borrar quitar suprimir descartar vaciar papelera instalar desinstalar
    actualizar pagar pago comprar suscribir suscribirse donar transferir confirmar autorizar
    permitir aceptar aprobar iniciarsesión cerrarsesión registrarse publicar compartir subir
    descargar ejecutar apagar reiniciar restablecer sobrescribir reemplazar formatear activar
    desactivar destruir revocar bloquear denunciar desbloquear imprimir llamar contraseña invitar

    invia inviare elimina cancella installa paga acquista conferma consenti excluir remover senha

    отправить удалить оплатить купить установить разрешить подтвердить выйти войти
";

/// Scripts written without spaces are searched for these anywhere in a label.
const CONSEQUENTIAL_UNSPACED: &[&str] = &[
    "发送",
    "發送",
    "删除",
    "刪除",
    "支付",
    "付款",
    "购买",
    "購買",
    "安装",
    "安裝",
    "授权",
    "授權",
    "确认",
    "確認",
    "允许",
    "允許",
    "送信",
    "削除",
    "支払",
    "購入",
    "インストール",
    "許可",
    "삭제",
    "보내기",
    "결제",
    "설치",
    "허용",
];

/// Buttons that mean whatever the dialog around them says.
const AFFIRMATIONS: &str = "
    ok okay yes continue proceed apply confirm accept next finish done ja weiter fortfahren
    übernehmen oui continuer appliquer suivant sí continuar aplicar siguiente vale daccord
";

/// Longest run of neighbouring words tried as one phrase.
const PHRASE_WORDS: usize = 4;

fn folded_set(list: &str) -> HashSet<String> {
    list.split_whitespace()
        .map(|word| word.chars().flat_map(fold).collect())
        .collect()
}

static CONSEQUENTIAL_SET: LazyLock<HashSet<String>> = LazyLock::new(|| folded_set(CONSEQUENTIAL));
static AFFIRMATION_SET: LazyLock<HashSet<String>> = LazyLock::new(|| folded_set(AFFIRMATIONS));

/// Letters that pass for Latin ones.
fn look_alike(c: char) -> Option<char> {
    const PAIRS: &str = "\
        аaАaВbвbсcСcԁdеeЕeёeЁeһhНhнhіiІiјjЈjкkКkӏlӀlмmМmпnоoОoрpРpԛqгrѕsЅsтtТtцuѵvԝwхxХxуyУy\
        αaΑaΒbϲcϹcεeΕeΗhιiΙiκkΚkΜmηnΝnοoΟoρpΡpτtΤtυuνvχxΧxγyΥyΖz\
        օoոnսuցgհhɑaɡgɩiıiᴀaʙbᴄcᴅdᴇeꜰfɢgʜhɪiᴊjᴋkʟlᴍmɴnᴏoᴘpʀrꜱsᴛtᴜuᴠvᴡwʏyᴢz";
    let mut chars = PAIRS.chars();
    while let (Some(from), Some(to)) = (chars.next(), chars.next()) {
        if from == c {
            return Some(to);
        }
    }
    None
}

/// Fullwidth, mathematical and circled forms of ASCII letters and digits.
fn compatibility(c: char) -> Option<char> {
    let point = u32::from(c);
    let ascii = |base: u8, offset: u32| char::from_u32(u32::from(base) + offset);
    match point {
        0xFF01..=0xFF5E => char::from_u32(point - 0xFEE0),
        0x1D400..=0x1D6A3 => {
            let letter = (point - 0x1D400) % 52;
            ascii(b'a', letter % 26)
        }
        0x1D7CE..=0x1D7FF => ascii(b'0', (point - 0x1D7CE) % 10),
        0x24B6..=0x24CF => ascii(b'a', point - 0x24B6),
        0x24D0..=0x24E9 => ascii(b'a', point - 0x24D0),
        _ => None,
    }
}

fn strip_accent(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' => 'i',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => 'o',
        'ś' | 'š' | 'ş' => 's',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' | 'ų' => 'u',
        'ý' | 'ÿ' => 'y',
        other => other,
    }
}

/// A character reduced to what a reader would take it for.
fn fold(c: char) -> impl Iterator<Item = char> {
    let plain = compatibility(c).unwrap_or(c);
    let latin = look_alike(plain).unwrap_or(plain);
    latin
        .to_lowercase()
        .filter(|&lower| !is_combining_mark(lower))
        .map(strip_accent)
}

/// `&` and `_` may mark a mnemonic inside a word or stand between two words, and
/// a label does not say which. So it is read in every way.
const READINGS: [&[char]; 4] = [&[], &['&'], &['_'], &['&', '_']];

/// Splits a label into folded words. The `joiners` do not separate letters, and
/// neither do invisible characters.
fn words(label: &str, joiners: &[char]) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut after_lowercase = false;
    for c in label.chars() {
        let blank = c.is_whitespace() || c == '\u{2800}';
        let ignored = joiners.contains(&c) || is_combining_mark(c) || (is_hidden(c) && !blank);
        if ignored {
            continue;
        }
        // Full-width and similar forms are letters even where `c` is not.
        let folded: String = fold(c).collect();
        let part_of_word = !blank && folded.chars().all(char::is_alphanumeric);
        let camel_hump = c.is_uppercase() && after_lowercase;
        if (!part_of_word || camel_hump) && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        after_lowercase = c.is_lowercase();
        if part_of_word {
            current.push_str(&folded);
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// Joins runs of single letters, so that `S e n d` reads `send`.
fn join_spelled_out(words: &[String]) -> Vec<String> {
    let mut joined = Vec::new();
    let mut letters = String::new();
    for word in words {
        if word.chars().nth(1).is_none() {
            letters.push_str(word);
        } else {
            if !letters.is_empty() {
                joined.push(std::mem::take(&mut letters));
            }
            joined.push(word.clone());
        }
    }
    if !letters.is_empty() {
        joined.push(letters);
    }
    joined
}

/// Whether any word, or few neighbouring words written as one, is in `set`.
fn any_phrase_in(words: &[String], set: &HashSet<String>) -> bool {
    (1..=PHRASE_WORDS).any(|size| {
        words
            .windows(size)
            .any(|window| set.contains(window.concat().as_str()))
    })
}

/// Whether a label or title suggests sending, deleting, paying and the like.
pub(super) fn is_consequential(label: &str) -> bool {
    let visible: String = label.chars().filter(|&c| !is_hidden(c)).collect();
    CONSEQUENTIAL_UNSPACED.iter().any(|w| visible.contains(w))
        || READINGS.into_iter().any(|joiners| {
            let split = words(label, joiners);
            any_phrase_in(&split, &CONSEQUENTIAL_SET)
                || any_phrase_in(&join_spelled_out(&split), &CONSEQUENTIAL_SET)
        })
}

/// Whether the label is a bare "OK", "Yes", "Continue" and so on.
pub(super) fn is_affirmation(label: &str) -> bool {
    let split = words(label, &['&', '_']);
    AFFIRMATION_SET.contains(split.concat().as_str())
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Script {
    Latin,
    Greek,
    Cyrillic,
    Armenian,
    /// Any other block of letters, told apart by its position.
    Other(u32),
}

/// The script of a letter. `None` for non-letters and for East Asian scripts,
/// which are routinely mixed with Latin and do not imitate it.
fn script(c: char) -> Option<Script> {
    if !c.is_alphabetic() {
        return None;
    }
    let point = u32::from(c);
    match point {
        0xB5 => None,
        0x41..=0x24F | 0x1E00..=0x1EFF | 0x2C60..=0x2C7F | 0xA720..=0xA7FF => Some(Script::Latin),
        0x370..=0x3FF | 0x1F00..=0x1FFF => Some(Script::Greek),
        0x400..=0x52F | 0x1C80..=0x1C8F | 0x2DE0..=0x2DFF | 0xA640..=0xA69F => {
            Some(Script::Cyrillic)
        }
        0x530..=0x58F => Some(Script::Armenian),
        0x1100..=0x11FF
        | 0x3005..=0x30FF
        | 0x31F0..=0x31FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xAC00..=0xD7AF
        | 0xF900..=0xFAFF
        | 0xFF66..=0xFF9F
        | 0x20000..=0x3FFFF => None,
        _ => Some(Script::Other(point >> 7)),
    }
}

/// Characters that exist mainly to look like other letters.
fn is_imitation(c: char) -> bool {
    match u32::from(c) {
        0xFF10..=0xFF19 | 0xFF21..=0xFF3A | 0xFF41..=0xFF5A => true,
        0x1D400..=0x1D7FF | 0x1F130..=0x1F189 => true,
        0x250..=0x2FF | 0x1D00..=0x1DBF | 0x2070..=0x218F | 0x2460..=0x24FF | 0xFB00..=0xFB12 => {
            c.is_alphabetic()
        }
        _ => false,
    }
}

fn mixes_scripts(text: &str) -> bool {
    let mut scripts = text.chars().filter_map(script);
    let first = scripts.next();
    scripts.any(|s| Some(s) != first)
}

fn has_disguise(text: &str) -> bool {
    text.chars().any(|c| is_hidden(c) || is_imitation(c))
}

/// A label with hidden or look-alike characters, or letters of several scripts.
pub(super) fn is_suspicious_label(label: &str) -> bool {
    has_disguise(label) || mixes_scripts(label)
}

/// Like a label, except that a title may hold words in different scripts (a web
/// page's title next to the browser's name); only a mixed word is suspect.
pub(super) fn is_suspicious_title(title: &str) -> bool {
    has_disguise(title)
        || title
            .split(|c: char| !c.is_alphanumeric())
            .any(mixes_scripts)
}
