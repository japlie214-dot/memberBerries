//! How well `memb_rag::memories_near` tells a repeat from a neighbour, on made-up memories of
//! unrelated subjects and languages: what `MEMORY_NEAR` is checked by. Needs a search model:
//! `MEMB_GEMMA_MODEL_DIR=<folder> cargo run --release -p memb --example repeat_probe`.
//!
//! same: one memory in other words. changed: the same thing with a new value (memb should ask, so
//! that the old one is updated). other: a different memory of the same subject.
type Memory = (&'static str, &'static str);

#[rustfmt::skip]
const PAIRS: &[(&str, &str, Memory, Memory)] = &[
    ("same", "kitchen", ("Sourdough proofs overnight in the fridge", "The dough rests at 4 degrees for 14 hours before baking."), ("Bread dough gets a long cold rise", "Loaves are left in the refrigerator for about fourteen hours, then baked.")),
    ("same", "clinic", ("Penicillin allergy of Mrs Okoye", "Mrs Okoye must not be given penicillin; she had a rash in 2019."), ("Okoye reacts to penicillin", "Do not prescribe penicillin to this patient because of an earlier skin reaction.")),
    ("same", "music", ("The choir rehearses on Tuesdays", "Rehearsal is every Tuesday at 19:30 in the parish hall."), ("Weekly choir practice", "The singers meet Tuesday evenings at half past seven in the hall of the parish.")),
    ("same", "law", ("Tenants give two months' notice", "The lease can be ended by the tenant with a notice period of two months."), ("Notice period for leaving the flat", "Whoever rents has to announce moving out two months ahead.")),
    ("same", "garden", ("Tomatoes need lime in spring", "The soil of the tomato bed is too acid, so lime is spread every March."), ("Yearly liming of the tomato bed", "Because the ground is sour, the bed for tomatoes gets lime each March.")),
    ("same", "code", ("API errors use problem+json", "Every endpoint returns errors as RFC 9457 problem details."), ("Error format of the REST service", "Failures are answered with an RFC 9457 problem document on all routes.")),
    ("same", "indonesian", ("Laporan mingguan dikirim hari Jumat", "Laporan penjualan dikirim ke kantor pusat setiap Jumat sore."), ("Jadwal pengiriman laporan penjualan", "Setiap hari Jumat sore, laporan penjualan mingguan harus sudah dikirim ke kantor pusat.")),
    ("same", "german", ("Der Server startet sonntags neu", "Jeden Sonntag um 3 Uhr wird der Mailserver neu gestartet."), ("Woechentlicher Neustart des Mailservers", "Der Mailserver faehrt in der Nacht zum Sonntag um drei Uhr herunter und wieder hoch.")),
    ("same", "english-indonesian", ("The warehouse closes at 17:00", "Goods can be picked up from the warehouse until five in the afternoon."), ("Gudang tutup pukul 17.00", "Barang bisa diambil di gudang sampai jam lima sore.")),
    ("same", "english-german", ("Invoices go to the tax adviser monthly", "All invoices are sent to the tax adviser on the first of each month."), ("Rechnungen gehen monatlich an die Steuerberaterin", "Am Ersten jedes Monats werden alle Rechnungen an die Steuerberaterin geschickt.")),
    ("same", "short", ("Prefers tea", "Drinks tea, not coffee."), ("No coffee", "Would rather have tea than coffee.")),
    ("same", "travel", ("Window seats on long flights", "On flights over four hours the traveller wants a window seat."), ("Seat preference in the air", "Book a place at the window whenever the flight is longer than four hours.")),
    ("changed", "kitchen", ("Oven temperature for bread", "Bread is baked at 230 degrees for 35 minutes."), ("Oven temperature for bread", "Bread is baked at 250 degrees for 28 minutes.")),
    ("changed", "clinic", ("Opening hours of the clinic", "The clinic is open from 8 to 16 on weekdays."), ("The clinic now opens later", "From May the clinic is open from 10 to 18 on weekdays.")),
    ("changed", "code", ("Database of the billing service", "The billing service stores its data in MySQL 8."), ("Billing moved to PostgreSQL", "The billing service now stores its data in PostgreSQL 17.")),
    ("changed", "indonesian", ("Harga sewa kios", "Harga sewa kios adalah 3 juta rupiah per bulan."), ("Harga sewa kios naik", "Mulai Januari harga sewa kios menjadi 4 juta rupiah per bulan.")),
    ("changed", "law", ("Hearing of the Meyer case", "The hearing in the Meyer case is on 4 March in room 12."), ("Meyer hearing postponed", "The hearing in the Meyer case was moved to 18 April in room 3.")),
    ("other", "kitchen", ("Sourdough proofs overnight in the fridge", "The dough rests at 4 degrees for 14 hours before baking."), ("The sourdough starter is fed twice a day", "The starter gets flour and water at 8 and at 20 o'clock.")),
    ("other", "kitchen", ("Oven temperature for bread", "Bread is baked at 230 degrees for 35 minutes."), ("The oven needs a new door seal", "Heat escapes at the bottom of the oven door since autumn.")),
    ("other", "clinic", ("Penicillin allergy of Mrs Okoye", "Mrs Okoye must not be given penicillin; she had a rash in 2019."), ("Mrs Okoye wants calls after 17:00", "She works during the day and can be reached by telephone in the evening.")),
    ("other", "clinic", ("Opening hours of the clinic", "The clinic is open from 8 to 16 on weekdays."), ("Vaccination hour at the clinic", "Vaccinations are given on Wednesdays without an appointment.")),
    ("other", "music", ("The choir rehearses on Tuesdays", "Rehearsal is every Tuesday at 19:30 in the parish hall."), ("The choir sings Bach at Easter", "The Easter concert of the choir is the St John Passion.")),
    ("other", "law", ("Tenants give two months' notice", "The lease can be ended by the tenant with a notice period of two months."), ("Tenants may keep one cat", "The lease allows one cat; dogs need the owner's permission.")),
    ("other", "law", ("Landlords give six months' notice", "The lease can be ended by the landlord with a notice period of six months."), ("Tenants give two months' notice", "The lease can be ended by the tenant with a notice period of two months.")),
    ("other", "garden", ("Tomatoes need lime in spring", "The soil of the tomato bed is too acid, so lime is spread every March."), ("Tomatoes are watered in the morning", "Watering the tomatoes in the evening brought mildew, so it is done before nine.")),
    ("other", "code", ("API errors use problem+json", "Every endpoint returns errors as RFC 9457 problem details."), ("API requests are limited to 100 a minute", "Every client may send 100 requests per minute to the REST service.")),
    ("other", "code", ("Database of the billing service", "The billing service stores its data in MySQL 8."), ("The billing service is written in Go", "Billing runs as a Go program behind the gateway.")),
    ("other", "indonesian", ("Laporan mingguan dikirim hari Jumat", "Laporan penjualan dikirim ke kantor pusat setiap Jumat sore."), ("Laporan stok dibuat setiap pagi", "Stok barang dihitung setiap pagi sebelum toko buka.")),
    ("other", "german", ("Der Server startet sonntags neu", "Jeden Sonntag um 3 Uhr wird der Mailserver neu gestartet."), ("Der Mailserver hat 64 GB Speicher", "Seit dem Umbau hat der Mailserver 64 GB Arbeitsspeicher.")),
    ("other", "short", ("Prefers tea", "Drinks tea, not coffee."), ("Prefers trains", "Takes the train, not the car.")),
    ("other", "travel", ("Window seats on long flights", "On flights over four hours the traveller wants a window seat."), ("Vegetarian meals on flights", "The traveller orders the vegetarian meal on every flight.")),
];

fn main() {
    let embed = |m: &Memory| {
        memb_rag::embed_node(m.0, m.1)
            .expect("the search model failed")
            .expect("no search model")
            .1
    };
    let mut scores: Vec<(&str, &str, f32, &str, &str)> = PAIRS
        .iter()
        .map(|(kind, what, a, b)| (*kind, *what, embed(a).cosine(&embed(b)), a.0, b.0))
        .collect();
    scores.sort_by(|a, b| b.2.total_cmp(&a.2));
    for (kind, what, s, a, b) in &scores {
        println!("{s:.3} {kind:<8} {what:<19} {a} | {b}");
    }
    for limit in [0.72, 0.74, 0.76, 0.78, 0.80, 0.82, 0.84, 0.86] {
        let at = |kind: &str| {
            let all = scores.iter().filter(|s| s.0 == kind);
            let asked = all.clone().filter(|s| s.2 >= limit).count();
            format!("{asked}/{}", all.count())
        };
        println!(
            "limit {limit:.2}: asks for same {}, changed {}, other {}",
            at("same"),
            at("changed"),
            at("other")
        );
    }
}
