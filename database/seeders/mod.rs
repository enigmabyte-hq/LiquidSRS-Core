use laravel::db::seeder;
use laravel::model::create;

use crate::models::{CardKind, PublicDeck, User};

#[seeder(default, without_events)]
pub async fn database() -> laravel::Result<()> {
    User::first_or_create(
        User::email.eq("test@example.com"),
        create!(User {
            email_verified_at: laravel::now(),
            ..
        }),
    )
    .await?;

    public_decks().await
}

/// Small sample decks so the library and the add-to-account flow have something to show.
#[seeder(without_events)]
pub async fn public_decks() -> laravel::Result<()> {
    let greetings = [
        ("你好", "nǐ hǎo: hello"),
        ("谢谢", "xièxie: thank you"),
        ("再见", "zàijiàn: goodbye"),
        ("请", "qǐng: please"),
        ("对不起", "duìbuqǐ: sorry"),
        ("没关系", "méi guānxi: it doesn't matter"),
        ("是", "shì: to be"),
        ("不", "bù: not, no"),
        ("我", "wǒ: I, me"),
        ("你", "nǐ: you"),
    ];

    let deck = public_deck(
        "mandarin-first-words",
        "Mandarin: first ten words",
        "A sample deck of ten everyday Mandarin words with pinyin, studied in both directions.",
        Some("zh"),
    )
    .await?;

    if deck.cards().count().await? == 0 {
        for (position, (front, back)) in greetings.into_iter().enumerate() {
            create!(deck.cards() { position: position as i32, kind: CardKind::Reverse, front, back }).await?;
        }
    }

    let deck = public_deck(
        "custom-card-demo",
        "Custom card demo",
        "Shows the card types: a cloze deletion and a custom card drawn in SVG and rendered in the sandbox.",
        None,
    )
    .await?;

    if deck.cards().count().await? == 0 {
        create!(deck.cards() {
            position: 0,
            kind: CardKind::Cloze,
            front: "A right angle measures {{c1::90}} degrees, a quarter of a {{c2::full turn}}.",
            back: "",
        })
        .await?;

        create!(deck.cards() {
            position: 1,
            kind: CardKind::Custom,
            front: "Which angle is marked in this triangle?",
            back: "The right angle, 90 degrees.",
            html: RIGHT_ANGLE_CARD,
        })
        .await?;
    }

    Ok(())
}

async fn public_deck(
    slug: &str,
    title: &str,
    description: &str,
    language: Option<&str>,
) -> laravel::Result<PublicDeck> {
    PublicDeck::first_or_create(
        PublicDeck::slug.eq(slug),
        create!(PublicDeck {
            title,
            description,
            language: language.map(str::to_owned),
            ..
        }),
    )
    .await
}

const RIGHT_ANGLE_CARD: &str = r##"<p>Which angle is marked in this triangle?</p>
<svg viewBox="0 0 220 160" width="220" role="img" aria-label="A triangle with one corner marked">
  <polygon points="20,140 200,140 20,20" fill="none" stroke="currentColor" stroke-width="3"/>
  <rect x="20" y="120" width="20" height="20" fill="none" stroke="#c2410c" stroke-width="3"/>
</svg>
<p class="answer"><strong>The right angle, 90 degrees.</strong></p>"##;
