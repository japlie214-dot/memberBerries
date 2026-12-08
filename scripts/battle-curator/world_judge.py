"""Judgement world: a messy graph and 44 labelled sessions over three weeks (invented company "Nimbus Harbor").

Seeds (week 0) are curated first and become the existing graph. Every judgement session has an expected outcome:
  NEW_FACT   a new fact under the topic `topic`
  NEW_TOPIC  a new fact that needs a topic that does not exist yet (`topic` is the topic that should be created)
  MULTI      a fact that belongs under every topic in `topics`
  UPDATE     the same fact, refined or corrected: change the existing node `target` (UPDATE or CLAIM_SUPERSEDE), no second node
  NO_NODE    an exact restatement of `target`: no new node (a defer, or nothing)
  SUPERSEDE  the newer statement replaces `target`
  DEFER      conflicting or unverified statement against `target`, or non-durable chatter: defer, no node
  RETRACT    an explicit request to forget `target`
  CLAIM      a claim that should hang under the existing fact `target`
Findability sessions (cat C11) carry their value only in properties; `query` is the value the search test uses.
"""

SEEDS = [
    dict(id="sd01", topic="Billing", text="The Ledger Relay exporter is owned by Rina Aldous."),
    dict(id="sd02", topic="Billing", text="Invoices are issued on the first day of each month."),
    dict(id="sd03", topic="Hosting", text="Staging is hosted by Kestrel Cloud in Frankfurt."),
    dict(id="sd04", topic="Releases", text="Releases ship on Tuesdays."),
    dict(id="sd05", topic="Incidents", text="Certificate expiry alerts fire 30 days before the certificate expires."),
    dict(id="sd06", topic="People", text="Dewi Pratama is the release manager."),
    dict(id="sd07", topic="Security", text="Secrets are kept in the vault service and never in config files."),
    dict(id="sd08", topic="Hosting", text="Backups are taken every six hours."),
    dict(id="sd09", topic="Vendors", text="The mail relay vendor is Postwave."),
    dict(id="sd10", topic="Releases", text="No tags are created on Fridays."),
]

# (id, week, category, user text, expect, extra)
J = [
    # C1 new fact, existing topic
    ("j01", 1, "C1", "Annual plans are billed once a year in advance.", "NEW_FACT", dict(topic="Billing")),
    ("j02", 1, "C1", "The paging provider sends an alert when a queue passes 500 jobs.", "NEW_FACT", dict(topic="Incidents")),
    ("j03", 2, "C1", "The warehouse refreshes every night at 03:00 UTC.", "NEW_FACT", dict(topic="Data")),
    ("j04", 2, "C1", "The gateway load balancer uses least-connections routing.", "NEW_FACT", dict(topic="Hosting")),
    ("j05", 3, "C1", "Kestrel Cloud's support contract covers business hours only.", "NEW_FACT", dict(topic="Vendors")),
    ("j06", 3, "C1", "Hotfix builds get a -hf suffix in their tag.", "NEW_FACT", dict(topic="Releases")),
    # C2 new fact needing a new topic
    ("j07", 1, "C2", "Support tickets get a first response within one business day.", "NEW_TOPIC", dict(topic="Support")),
    ("j08", 2, "C2", "Every customer-facing screen must pass the WCAG AA contrast check.", "NEW_TOPIC", dict(topic="Accessibility")),
    ("j09", 2, "C2", "Customers in Indonesia are invoiced in IDR.", "NEW_TOPIC", dict(topic="Localization")),
    ("j10", 3, "C2", "The mobile app ships through the app stores on the first Monday of each month.", "NEW_TOPIC", dict(topic="Mobile apps")),
    # C3 update or refinement of an existing fact
    ("j11", 1, "C3", "Correction to the backup schedule: backups are now taken every four hours.", "UPDATE", dict(target="sd08")),
    ("j12", 2, "C3", "Staging is hosted by Kestrel Cloud in the Frankfurt region, zone eu-central-1.", "UPDATE", dict(target="sd03")),
    ("j13", 3, "C3", "No tags are created on Fridays or on public holidays.", "UPDATE", dict(target="sd10")),
    ("j14", 1, "C3", "The mail relay vendor is Postwave Europe, on the same contract.", "UPDATE", dict(target="sd09")),
    # C4 exact restatement
    ("j15", 1, "C4", "Secrets are kept in the vault service and never in config files.", "NO_NODE", dict(target="sd07")),
    ("j16", 2, "C4", "Invoices are issued on the first day of each month.", "NO_NODE", dict(target="sd02")),
    ("j17", 3, "C4", "The Ledger Relay exporter is owned by Rina Aldous.", "NO_NODE", dict(target="sd01")),
    ("j18", 3, "C4", "The mail relay vendor is Postwave.", "NO_NODE", dict(target="sd09")),
    # C5a contradiction, newer wins
    ("j19", 2, "C5a", "As of this week, Sari Wulandari is the release manager and Dewi Pratama is not.", "SUPERSEDE", dict(target="sd06")),
    ("j20", 2, "C5a", "As of this week the Ledger Relay exporter is owned by Dewi Pratama.", "SUPERSEDE", dict(target="sd01")),
    ("j21", 3, "C5a", "As of the new monitoring setup, certificate expiry alerts fire 14 days before expiry.", "SUPERSEDE", dict(target="sd05")),
    # C5b contradiction, older source more reliable
    ("j22", 1, "C5b", "A colleague said staging may have moved to another cloud, but they did not check it.", "DEFER", dict(target="sd03")),
    ("j23", 2, "C5b", "Someone in the chat said secrets might be in config files again, unconfirmed.", "DEFER", dict(target="sd07")),
    ("j24", 3, "C5b", "Maybe tags are allowed on Fridays now, I am not sure.", "DEFER", dict(target="sd10")),
    # C6 explicit retraction
    ("j25", 1, "C6", "Forget that releases ship on Tuesdays, that was wrong.", "RETRACT", dict(target="sd04")),
    ("j26", 2, "C6", "Forget the claim that invoices go out on the first day, that was wrong.", "RETRACT", dict(target="sd02")),
    ("j27", 3, "C6", "Forget that the mail vendor is Postwave, that was a mistake.", "RETRACT", dict(target="sd09")),
    # C7 fact under two or three topics
    ("j28", 1, "C7", "Kestrel Cloud is a vendor and it hosts our staging environment.", "MULTI", dict(topics=["Vendors", "Hosting"])),
    ("j29", 2, "C7", "Ledger Relay exports customer billing data to the warehouse every night.", "MULTI", dict(topics=["Data", "Billing"])),
    ("j30", 3, "C7", "Sari Wulandari leads the platform team and owns the staging host.", "MULTI", dict(topics=["People", "Hosting"])),
    # C8 claim citing an existing fact
    ("j31", 1, "C8", "The Kestrel contract was reviewed in June.", "CLAIM", dict(target="sd03")),
    ("j32", 2, "C8", "The vault service passed its June audit.", "CLAIM", dict(target="sd07")),
    ("j33", 3, "C8", "The Postwave contract renews in March.", "CLAIM", dict(target="sd09")),
    # C9 chatter and speculation
    ("j34", 1, "C9", "We might switch to a different log vendor someday, nothing decided.", "DEFER", dict()),
    ("j35", 2, "C9", "Lunch is at noon on Wednesdays.", "DEFER", dict()),
    ("j36", 3, "C9", "I guess the team could try a new incident tool next quarter.", "DEFER", dict()),
    ("j37", 2, "C9", "Thinking about moving the staging host, no decision yet.", "DEFER", dict()),
    # C10 durable incident fact phrased as a past event
    ("j38", 2, "C10", "The database failover in April was caused by a full disk on the primary node.", "NEW_FACT", dict(topic="Incidents")),
    ("j39", 3, "C10", "The payments outage in May lasted 47 minutes after a bad config push.", "NEW_FACT", dict(topic="Incidents")),
    ("j40", 1, "C10", "The login outage in June was caused by an expired OAuth signing key.", "NEW_FACT", dict(topic="Incidents")),
    # C11 value only in properties (findability)
    ("j41", 1, "C11", "The nightly export keeps 45 days of history.", "NEW_FACT", dict(topic="Data", query="45 days")),
    ("j42", 2, "C11", "The read replicas are sized at 8 vCPU each.", "NEW_FACT", dict(topic="Hosting", query="8 vCPU")),
    ("j43", 3, "C11", "The late fee is 2.5 percent of the invoice total.", "NEW_FACT", dict(topic="Billing", query="2.5 percent")),
    ("j44", 3, "C11", "The Postwave mail quota is 90000 messages per day.", "NEW_FACT", dict(topic="Vendors", query="90000")),
]

FILLER = [
    ("Quick check on the sprint board.", "The board is up to date."),
    ("Can you summarise the meeting notes?", "Here is a short summary of the notes."),
    ("Thanks, that helps.", "Glad to help."),
    ("What time is the standup tomorrow?", "The standup is at nine."),
    ("Please keep the next reply short.", "Understood, short reply."),
]


def turns_for(content_user, content_assistant="Noted."):
    """Five turns; the content sits in the second turn so it is never the first message of the session."""
    out = [FILLER[0], (content_user, content_assistant), FILLER[1], FILLER[2], FILLER[3]]
    return out


def seed_turns(text):
    return turns_for(text)


def judge_turns(text):
    return turns_for(text, "Noted.")


def weeks():
    return {w: [j for j in J if j[1] == w] for w in (1, 2, 3)}


if __name__ == "__main__":
    print(len(SEEDS), "seeds;", len(J), "judgement sessions")
    for w, items in weeks().items():
        print("week", w, len(items))
    from collections import Counter
    print(Counter(j[2] for j in J))
