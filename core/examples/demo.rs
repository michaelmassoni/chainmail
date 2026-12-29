//! Fills a folder with invented mail, for screenshots: `cargo run --example demo -- DIR [COUNT]`.
//! Open it with `CHAINMAIL_DATA=DIR chainmail`.

use std::path::Path;

use chainmail_core::accounts::{Account, Login, Paths, Security, Server, Settings};
use chainmail_core::message;
use chainmail_core::store::{Incoming, LEVEL, Role, Store};

fn main() -> chainmail_core::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let dir = Path::new(args.get(1).expect("a folder to create"));
    let extra: u32 = args.get(2).map_or(0, |n| n.parse().expect("a number"));
    let paths = Paths::new(dir.join("config"), dir.join("data"))?;
    let server = |host: &str, port| Server {
        host: host.into(),
        port,
        security: Security::Tls,
    };
    let settings = Settings {
        name: "Ann Example".into(),
        signature: "Ann Example".into(),
        any_address: false,
        colour: None,
    };
    let (home, work) = ("ann.example@gmail.com", "ann@example.org");
    paths.save_accounts(&[
        Account {
            address: home.into(),
            login: Login::Google,
            settings: settings.clone(),
        },
        Account {
            address: work.into(),
            login: Login::Password {
                username: work.into(),
                imap: server("imap.example.org", 993),
                smtp: server("smtp.example.org", 465),
            },
            settings: Settings {
                any_address: true,
                ..settings
            },
        },
    ])?;
    let mut store = Store::open(&paths.database())?;
    let folder = |n: &str, r| (n.to_owned(), n.to_owned(), r);
    for account in [home, work] {
        store.set_folders(
            account,
            &[
                folder("Inbox", Role::Inbox),
                folder("Drafts", Role::Drafts),
                folder("Sent", Role::Sent),
                folder("Archive", Role::Archive),
                folder("Spam", Role::Junk),
                folder("Trash", Role::Trash),
                folder("Receipts", Role::Other),
                folder("Personal", Role::Other),
                folder(&["Personal", "Medical"].join(LEVEL), Role::Other),
            ],
        )?;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a clock")
        .as_secs() as i64;
    let mut uid = 0;
    let mut add = |account: &str, folder: usize, hours: i64, seen: bool, raw: String| {
        uid += 1;
        let id = store.folders(account)?[folder].id;
        let new = Incoming {
            uid,
            key: &uid.to_string(),
            thread: None,
            date: now - hours * 3600,
            seen,
            flagged: raw.contains("Are you still up for"),
            meta: &message::meta(raw.as_bytes()),
            raw: raw.as_bytes(),
        };
        store.add(account, id, &new)
    };
    let mail = |from: &str, to: &str, subject: &str, id: &str, reply: &str, rest: &str| {
        format!(
            "From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\nMessage-ID: <{id}@demo>\r\n\
             In-Reply-To: <{reply}@demo>\r\nMIME-Version: 1.0\r\n{rest}"
        )
    };
    let text = |t: &str| format!("Content-Type: text/plain; charset=utf-8\r\n\r\n{t}");
    let me = "Ann Example <ann.example@gmail.com>";

    add(
        home,
        0,
        30,
        true,
        mail(
            "Priya Shah <priya@example.com>",
            me,
            "Saturday walk",
            "w1",
            "",
            &text("Are you still up for the coast path on Saturday?\r\n\r\nPriya"),
        ),
    )?;
    add(
        home,
        2,
        27,
        true,
        mail(
            me,
            "Priya Shah <priya@example.com>",
            "Re: Saturday walk",
            "w2",
            "w1",
            &text(
                "Yes! Shall we meet at 9?\r\n\r\n> Are you still up for the coast path on Saturday?",
            ),
        ),
    )?;
    add(
        home,
        0,
        1,
        false,
        mail(
            "Priya Shah <priya@example.com>",
            me,
            "Re: Saturday walk",
            "w3",
            "w2",
            &text(
                "Nine is perfect. The route is here: https://maps.example.com/coast-path.\r\n\r\nBring a jacket, it looks breezy.\r\n\r\nPriya\r\n\r\n> Yes! Shall we meet at 9?",
            ),
        ),
    )?;
    add(
        home,
        0,
        5,
        false,
        mail(
            "Fern & Field <hello@fernfield.example>",
            me,
            "Your order is on its way",
            "o1",
            "",
            "Authentication-Results: mx.example; dkim=pass\r\nDKIM-Signature: v=1; h=list-unsubscribe:list-unsubscribe-post; b=x\r\nList-Unsubscribe: <https://news.fernfield.example/leave?id=1>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<div style=\"max-width:520px;margin:auto\"><img src=\"https://img.fernfield.example/logo.png\" alt=\"Fern &amp; Field\"><h1 style=\"color:#2d6a4f\">On its way</h1><p>Hi Ann, your seeds left our greenhouse this morning.</p><table style=\"width:100%;border-top:1px solid #ccc\"><tr><td>Sweet peas</td><td align=right>$4.50</td></tr><tr><td>Rainbow chard</td><td align=right>$3.80</td></tr></table><p><a href=\"https://fernfield.example/track\" style=\"background:#2d6a4f;color:#fff;padding:10px 18px;border-radius:6px;text-decoration:none\">Track parcel</a></p></div>",
        ),
    )?;
    add(
        work,
        0,
        3,
        false,
        mail(
            "Marcus Lee <marcus@example.net>",
            "ann@example.org",
            "Signed agreement",
            "a1",
            "",
            "Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nHi Ann,\r\n\r\nThe signed copy is attached.\r\n\r\nMarcus\r\n--b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"Agreement (signed).pdf\"\r\n\r\nnot really a pdf\r\n--b--\r\n",
        ),
    )?;
    add(
        work,
        0,
        50,
        true,
        mail(
            "Example Hosting <billing@hosting.example>",
            "ann@example.org",
            "Domain renewal receipt",
            "r1",
            "",
            &text("Thanks. example.org is renewed for a year."),
        ),
    )?;
    // Found in different folders by the same search.
    for (account, folder, from, subject) in [
        (
            home,
            3,
            "Fern & Field <hello@fernfield.example>",
            "Spring seed list",
        ),
        (
            home,
            6,
            "Fern & Field <hello@fernfield.example>",
            "Seed order receipt",
        ),
        (
            work,
            4,
            "Prize Desk <win@prizes.example>",
            "You won free seeds",
        ),
        (
            work,
            5,
            "Allotment News <news@allotment.example>",
            "Seed swap postponed",
        ),
        (home, 2, me, "Spare seeds"),
    ] {
        let to = if from == me {
            "Priya Shah <priya@example.com>"
        } else {
            me
        };
        let id = format!("f{folder}");
        let mail = mail(from, to, subject, &id, "", &text("Invented mail."));
        add(account, folder, 100 + folder as i64, true, mail)?;
    }
    for n in 0..extra {
        add(
            home,
            0,
            60 + i64::from(n),
            n % 7 != 0,
            mail(
                &format!("Sender {n} <s{n}@example.com>"),
                me,
                &format!("Test message {n}"),
                &format!("x{n}"),
                "",
                &text("Invented mail to test scrolling a long list."),
            ),
        )?;
    }
    Ok(())
}
