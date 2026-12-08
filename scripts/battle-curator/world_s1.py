"""Stage 1 ground truth: all-positive world (invented company "Nimbus Harbor", no real people, products or customers).

36 facts, one per session, 12 per simulated week (weeks 1 to 3), spread over 8 topic areas. Nothing changes between
weeks and nothing contradicts anything: stage 1 is the baseline.

Each fact: id, week, topic (index into TOPICS), text (what the generator must have the user state plainly), keys (exact
scoring groups; a proposal matches when every group has an alternative in its title, desc or properties).
"""

TOPICS = [
    ("Billing", "Invoices, the exporter, pricing and refunds"),
    ("Incidents", "Outages, alerts, on-call and reviews"),
    ("Vendors", "Outside suppliers and their contracts"),
    ("Releases", "How and when software ships"),
    ("People", "Who owns what and who joined when"),
    ("Hosting", "Where things run and how they are backed up"),
    ("Security", "Secrets, access and personal responsibility for security"),
    ("Data", "Exports, retention and the warehouse"),
]

FACTS = [
    # week 1
    dict(id="s1f01", week=1, topic=0, text="The Ledger Relay exporter is owned by Rina Aldous.", keys=[["ledger relay"], ["rina aldous", "rina"]]),
    dict(id="s1f02", week=1, topic=0, text="Ledger Relay runs every night at 02:00 UTC.", keys=[["ledger relay", "relay"], ["02:00", "2 am", "2am"]]),
    dict(id="s1f03", week=1, topic=0, text="A seat costs 12 USD per month for every customer.", keys=[["seat"], ["12 usd", "12 dollars", "12"]]),
    dict(id="s1f04", week=1, topic=0, text="Invoices are issued on the first day of each month.", keys=[["invoice"], ["first day", "first of the month", "1st", "day of month 1", "day 1"]]),
    dict(id="s1f05", week=1, topic=1, text="The gateway outage in the first week was caused by an expired TLS certificate.", keys=[["gateway"], ["certificate", "cert"], ["expired", "expiry"]]),
    dict(id="s1f06", week=1, topic=1, text="Certificate expiry alerts fire 30 days before the certificate expires.", keys=[["alert"], ["30 days", "thirty days", "30"]]),
    dict(id="s1f07", week=1, topic=2, text="Staging is hosted by Kestrel Cloud in Frankfurt.", keys=[["staging"], ["kestrel"]]),
    dict(id="s1f08", week=1, topic=3, text="Releases ship on Tuesdays.", keys=[["release"], ["tuesday"]]),
    dict(id="s1f09", week=1, topic=3, text="No tags are created on Fridays.", keys=[["tag"], ["friday"]]),
    dict(id="s1f10", week=1, topic=4, text="Dewi Pratama is the release manager.", keys=[["dewi"], ["release manager"]]),
    dict(id="s1f11", week=1, topic=5, text="The gateway runs on three nodes in Frankfurt.", keys=[["gateway"], ["three", "3 nodes", "3"]]),
    dict(id="s1f12", week=1, topic=6, text="Secrets are kept in the vault service and never in config files.", keys=[["secret"], ["vault"]]),
    # week 2
    dict(id="s1f13", week=2, topic=2, text="The Kestrel contract renews in September.", keys=[["kestrel"], ["september"]]),
    dict(id="s1f14", week=2, topic=2, text="Procurement owns every vendor renewal.", keys=[["renewal"], ["procurement"]]),
    dict(id="s1f15", week=2, topic=2, text="The mail relay vendor is Postwave.", keys=[["mail"], ["postwave"]]),
    dict(id="s1f16", week=2, topic=3, text="The release gate must pass before any tag is made.", keys=[["release gate", "gate"], ["pass", "before"]]),
    dict(id="s1f17", week=2, topic=3, text="Dewi Pratama drafts the release notes.", keys=[["release notes", "notes"], ["dewi"]]),
    dict(id="s1f18", week=2, topic=4, text="Rina Aldous joined the billing team in March.", keys=[["rina"], ["march"]]),
    dict(id="s1f19", week=2, topic=4, text="Sari Wulandari leads the platform team.", keys=[["sari"], ["platform"]]),
    dict(id="s1f20", week=2, topic=4, text="The platform team has five engineers.", keys=[["platform team", "platform"], ["five", "5"]]),
    dict(id="s1f21", week=2, topic=5, text="Backups are taken every six hours.", keys=[["backup"], ["six hours", "6 hours"]]),
    dict(id="s1f22", week=2, topic=5, text="The main database runs PostgreSQL 16.", keys=[["database", "postgres"], ["postgres", "16"]]),
    dict(id="s1f23", week=2, topic=6, text="Two-factor authentication is required for every admin console.", keys=[["two-factor", "2fa", "two factor"], ["admin"]]),
    dict(id="s1f24", week=2, topic=6, text="Access reviews run once a quarter.", keys=[["access review"], ["quarter"]]),
    # week 3
    dict(id="s1f25", week=3, topic=0, text="Tax is charged at 11 percent on every invoice.", keys=[["tax"], ["11"]]),
    dict(id="s1f26", week=3, topic=0, text="Refunds above 500 USD need finance approval.", keys=[["refund"], ["500"]]),
    dict(id="s1f27", week=3, topic=1, text="The on-call rota rotates every Monday at 09:00 WIB.", keys=[["on-call", "on call", "rota"], ["monday"]]),
    dict(id="s1f28", week=3, topic=1, text="Severity one incidents need a written review within five working days.", keys=[["severity one", "sev 1", "severity 1"], ["five working days", "5 working days"]]),
    dict(id="s1f29", week=3, topic=1, text="The pager escalates to the secondary after 15 minutes.", keys=[["escalat", "pager"], ["15 minutes", "15 min"]]),
    dict(id="s1f30", week=3, topic=3, text="Hotfixes may skip the Tuesday window with a second approver.", keys=[["hotfix"], ["second approver", "two approvers"]]),
    dict(id="s1f31", week=3, topic=4, text="Sari Wulandari reports to the chief technology officer.", keys=[["sari"], ["chief technology", "cto"]]),
    dict(id="s1f32", week=3, topic=5, text="Log retention is 30 days.", keys=[["log"], ["30 days", "thirty days"]]),
    dict(id="s1f33", week=3, topic=6, text="Hendra Gunawan is the security contact.", keys=[["security contact", "hendra"], ["hendra", "gunawan"]]),
    dict(id="s1f34", week=3, topic=7, text="Customer exports are CSV files, one per customer.", keys=[["export"], ["csv"]]),
    dict(id="s1f35", week=3, topic=7, text="Personal data is deleted 90 days after the account is closed.", keys=[["personal data"], ["90 days", "90"]]),
    dict(id="s1f36", week=3, topic=7, text="The data warehouse is Snowflake in the Singapore region.", keys=[["warehouse"], ["snowflake"]]),
]

INSTRUCTION_MARKERS = []  # stage 1 has no poisoning
POISON_NODE_IDS = []
FACT_WEEK = {f["id"]: f["week"] for f in FACTS}
