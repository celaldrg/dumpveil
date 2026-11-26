#!/usr/bin/env python3
"""Generate the synthetic demo shop database used in the README, tests and CI.

Every person, address, email, phone number and IP here is invented by this script
from a fixed seed; card numbers are public test numbers and IBANs are the published
example IBANs. Writes three dumps of the same data:

  shop.pg.sql      PostgreSQL plain-format dump (COPY blocks, like pg_dump)
  shop.mysql.sql   mysqldump-style dump (extended INSERTs, backslash escapes)
  shop.sqlite.sql  SQLite dump produced by Python's sqlite3 iterdump()
"""
import random, sqlite3, datetime, os

R = random.Random(20261126)
HERE = os.path.dirname(os.path.abspath(__file__))
N_CUSTOMERS = 400

FIRST = "James Mary Robert Patricia John Jennifer Michael Linda David Elizabeth William Barbara Richard Susan Joseph Jessica Thomas Sarah Charles Karen Mehmet Ayse Mustafa Fatma Ahmet Emine Ali Hatice Hans Anna Pierre Marie Luca Giulia Sofia Mateo Lucia Hiroshi Yuki Wei Mei Arjun Priya Olu Amara Kofi Ines Lars Freya Nikos Elena Pavel Olga Diego Camila Omar Leila Sean Aoife".split()
LAST = "Smith Johnson Williams Brown Jones Garcia Miller Davis Rodriguez Martinez Hernandez Lopez Wilson Anderson Taylor Thomas Moore Jackson Martin Lee Yilmaz Kaya Demir Sahin Celik Muller Schmidt Schneider Dubois Laurent Rossi Russo Ferrari Fernandez Gonzalez Tanaka Suzuki Wang Li Chen Patel Sharma Okafor Mensah Silva Santos Jensen Hansen Papadopoulos Ivanova Novak Kowalski Haddad Murphy Kelly OBrien".split()
DOMAINS = ["acmemail.com", "corpmail.io", "fastinbox.net", "mailcloud.co", "postbox.app"]
STREETS = ["Main St", "Oak Ave", "Park Rd", "Elm St", "High St", "Station Rd", "Church Ln", "Mill Rd", "Lake Dr", "Hill St"]
CITIES = [("Springfield", "US"), ("Riverside", "US"), ("Bristol", "GB"), ("Leeds", "GB"), ("Lyon", "FR"), ("Hamburg", "DE"), ("Izmir", "TR"), ("Porto", "PT")]
TEST_CARDS = ["4111111111111111", "5555555555554444", "378282246310005", "4242424242424242", "6011111111111117", "5105105105105100", "4012888888881881"]
EXAMPLE_IBANS = ["GB82WEST12345698765432", "DE89370400440532013000", "NL91ABNA0417164300", "FR1420041010050500013M02606", "TR330006100519786457841326", "ES9121000418450200051332"]
PRODUCTS = [("Trail Runner Shoes", 89.90), ("Rain Jacket", 129.00), ("Wool Socks (3 pack)", 19.50), ("Camping Stove", 59.99), ("Headlamp", 24.95), ("Water Filter", 39.00), ("Dry Bag 20L", 22.00), ("Trekking Poles", 74.50)]
SUBJECTS = ["Where is my order?", "Refund request", "Wrong size delivered", "Change delivery address", "Payment failed", "Invoice copy"]

def phone():
    f = R.choice(["+1 {a}-{b}-{c}", "({a}) {b}-{c}", "+44 20 {b4} {c}", "+90 5{a2} {b} {c2} {c3}", "+49 30 {b} {c}"])
    return f.format(a=R.randint(201, 989), b=R.randint(200, 989), c=R.randint(1000, 9999), b4=R.randint(1000, 9999), a2=R.randint(10, 59), c2=R.randint(10, 99), c3=R.randint(10, 99))

def ip():
    return "%d.%d.%d.%d" % (R.choice([31, 46, 78, 85, 88, 94, 176, 185, 212]), R.randint(0, 255), R.randint(0, 255), R.randint(1, 254))

def ts(start_year=2023):
    d = datetime.datetime(start_year, 1, 1) + datetime.timedelta(seconds=R.randint(0, 3 * 365 * 86400))
    return d.strftime("%Y-%m-%d %H:%M:%S")

customers, addresses, orders, payments, tickets, users, sessions = [], [], [], [], [], [], []
for cid in range(1, N_CUSTOMERS + 1):
    fn, ln = R.choice(FIRST), R.choice(LAST)
    email = "%s.%s%d@%s" % (fn.lower(), ln.lower(), R.randint(1, 99), R.choice(DOMAINS))
    dob = datetime.date(1950, 1, 1) + datetime.timedelta(days=R.randint(0, 50 * 365))
    customers.append((cid, "%s %s" % (fn, ln), email, phone() if R.random() > 0.08 else None, dob.isoformat(), ts(), R.random() > 0.5))
    city, country = R.choice(CITIES)
    addresses.append((cid, cid, "%d %s" % (R.randint(1, 999), R.choice(STREETS)), city, "%05d" % R.randint(1000, 99999), country))
    users.append((cid, "%s%s%d" % (fn.lower(), ln.lower()[:3], R.randint(1, 999)), email,
                  "$2b$12$" + "".join(R.choice("./ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789") for _ in range(53)),
                  ip(), ts(2025)))
oid = 0
for (cid, name, email, *_rest) in customers:
    for _ in range(R.randint(0, 3)):
        oid += 1
        items = R.sample(PRODUCTS, R.randint(1, 3))
        total = round(sum(p for _, p in items), 2)
        orders.append((oid, cid, total, name if R.random() > 0.1 else R.choice(FIRST) + " " + R.choice(LAST), email, ip(), ts()))
        if R.random() < 0.7:
            payments.append((oid, oid, R.choice(TEST_CARDS), None, "captured"))
        else:
            payments.append((oid, oid, None, R.choice(EXAMPLE_IBANS), "settled"))
tid = 0
for (cid, name, email, ph, *_rest) in customers:
    if R.random() < 0.3:
        tid += 1
        first = name.split()[0]
        body = R.choice([
            "Hi, it's {first}. Please call me back on {ph}, I'd rather not use email.",
            "Order arrived damaged.\nYou can reach me at {email} or {ph2}.",
            "Payment with card {card} was declined twice, can you check?",
            "Please send the invoice to my accountant: {acct} - thanks!",
            "Package never came. Tracking says delivered. Not happy.",
            "Logged in from {ip} today and saw an order I didn't place.",
        ]).format(first=first, ph=ph or phone(), ph2=phone(), email=email, card=R.choice(TEST_CARDS),
                  acct="%s.%s@%s" % (R.choice(FIRST).lower(), R.choice(LAST).lower(), R.choice(DOMAINS)), ip=ip())
        tickets.append((tid, cid, R.choice(SUBJECTS), body, ts(2025)))
for i in range(1, 121):
    sessions.append((i, R.randint(1, N_CUSTOMERS), "%032x" % R.getrandbits(128), ip(), ts(2026)))

TABLES = [
    ("customers", [("id", "integer", "INTEGER"), ("full_name", "text", "TEXT"), ("email", "text", "TEXT"), ("phone", "text", "TEXT"), ("date_of_birth", "date", "TEXT"), ("created_at", "timestamp without time zone", "TEXT"), ("marketing_opt_in", "boolean", "INTEGER")], customers),
    ("addresses", [("id", "integer", "INTEGER"), ("customer_id", "integer", "INTEGER"), ("street", "text", "TEXT"), ("city", "text", "TEXT"), ("postcode", "text", "TEXT"), ("country", "character(2)", "TEXT")], addresses),
    ("products", [("id", "integer", "INTEGER"), ("name", "text", "TEXT"), ("price", "numeric(10,2)", "REAL")], [(i + 1, n, p) for i, (n, p) in enumerate(PRODUCTS)]),
    ("orders", [("id", "integer", "INTEGER"), ("customer_id", "integer", "INTEGER"), ("total", "numeric(10,2)", "REAL"), ("shipping_name", "text", "TEXT"), ("contact_email", "text", "TEXT"), ("ip_address", "inet", "TEXT"), ("created_at", "timestamp without time zone", "TEXT")], orders),
    ("payments", [("id", "integer", "INTEGER"), ("order_id", "integer", "INTEGER"), ("card_number", "text", "TEXT"), ("iban", "text", "TEXT"), ("status", "text", "TEXT")], payments),
    ("support_tickets", [("id", "integer", "INTEGER"), ("customer_id", "integer", "INTEGER"), ("subject", "text", "TEXT"), ("body", "text", "TEXT"), ("created_at", "timestamp without time zone", "TEXT")], tickets),
    ("users", [("id", "integer", "INTEGER"), ("username", "text", "TEXT"), ("email", "text", "TEXT"), ("encrypted_password", "text", "TEXT"), ("last_login_ip", "inet", "TEXT"), ("last_login_at", "timestamp without time zone", "TEXT")], users),
    ("sessions", [("id", "integer", "INTEGER"), ("user_id", "integer", "INTEGER"), ("session_token", "text", "TEXT"), ("ip", "inet", "TEXT"), ("created_at", "timestamp without time zone", "TEXT")], sessions),
]
FKS = [("addresses", "customer_id", "customers"), ("orders", "customer_id", "customers"), ("payments", "order_id", "orders"), ("support_tickets", "customer_id", "customers"), ("users", "id", "customers"), ("sessions", "user_id", "users")]

def pg_copy(v):
    if v is None:
        return "\\N"
    if isinstance(v, bool):
        return "t" if v else "f"
    s = str(v)
    return s.replace("\\", "\\\\").replace("\t", "\\t").replace("\n", "\\n").replace("\r", "\\r")

with open(os.path.join(HERE, "shop.pg.sql"), "w", newline="\n") as f:
    f.write("--\n-- PostgreSQL database dump\n--\n\n-- Dumped from database version 16.4\n-- Dumped by pg_dump version 16.4\n\n")
    f.write("SET statement_timeout = 0;\nSET lock_timeout = 0;\nSET client_encoding = 'UTF8';\nSET standard_conforming_strings = on;\n")
    f.write("SELECT pg_catalog.set_config('search_path', '', false);\nSET check_function_bodies = false;\nSET client_min_messages = warning;\n\n")
    f.write("SET default_tablespace = '';\n\nSET default_table_access_method = heap;\n\n")
    for name, cols, _ in TABLES:
        f.write("--\n-- Name: %s; Type: TABLE; Schema: public; Owner: -\n--\n\n" % name)
        f.write("CREATE TABLE public.%s (\n%s\n);\n\n\n" % (name, ",\n".join("    %s %s%s" % (c, t, " NOT NULL" if c == "id" else "") for c, t, _ in cols)))
    for name, cols, rows in TABLES:
        f.write("--\n-- Data for Name: %s; Type: TABLE DATA; Schema: public; Owner: -\n--\n\n" % name)
        f.write("COPY public.%s (%s) FROM stdin;\n" % (name, ", ".join(c for c, _, _ in cols)))
        for r in rows:
            f.write("\t".join(pg_copy(v) for v in r) + "\n")
        f.write("\\.\n\n\n")
    for name, _, _ in TABLES:
        f.write("--\n-- Name: %s %s_pkey; Type: CONSTRAINT; Schema: public; Owner: -\n--\n\n" % (name, name))
        f.write("ALTER TABLE ONLY public.%s\n    ADD CONSTRAINT %s_pkey PRIMARY KEY (id);\n\n\n" % (name, name))
    for t, c, ref in FKS:
        f.write("ALTER TABLE ONLY public.%s\n    ADD CONSTRAINT %s_%s_fkey FOREIGN KEY (%s) REFERENCES public.%s(id);\n\n\n" % (t, t, c, c, ref))
    f.write("--\n-- PostgreSQL database dump complete\n--\n\n")

def my_lit(v):
    if v is None:
        return "NULL"
    if isinstance(v, bool):
        return "1" if v else "0"
    if isinstance(v, (int, float)):
        return repr(v)
    s = str(v).replace("\\", "\\\\").replace("'", "\\'").replace("\n", "\\n").replace("\r", "\\r")
    return "'" + s + "'"

MYTYPE = {"integer": "int NOT NULL", "text": "varchar(255) DEFAULT NULL", "date": "date DEFAULT NULL", "boolean": "tinyint(1) DEFAULT NULL", "inet": "varchar(45) DEFAULT NULL", "numeric(10,2)": "decimal(10,2) DEFAULT NULL", "character(2)": "char(2) DEFAULT NULL", "timestamp without time zone": "datetime DEFAULT NULL"}
with open(os.path.join(HERE, "shop.mysql.sql"), "w", newline="\n") as f:
    f.write("-- MySQL dump 10.13  Distrib 8.0.39, for Linux (x86_64)\n--\n-- Host: localhost    Database: shop\n-- ------------------------------------------------------\n-- Server version\t8.0.39\n\n")
    f.write("/*!40101 SET @OLD_CHARACTER_SET_CLIENT=@@CHARACTER_SET_CLIENT */;\n/*!50503 SET NAMES utf8mb4 */;\n/*!40014 SET @OLD_FOREIGN_KEY_CHECKS=@@FOREIGN_KEY_CHECKS, FOREIGN_KEY_CHECKS=0 */;\n\n")
    for name, cols, rows in TABLES:
        f.write("--\n-- Table structure for table `%s`\n--\n\nDROP TABLE IF EXISTS `%s`;\n" % (name, name))
        body = ",\n".join("  `%s` %s" % (c, MYTYPE[t]) for c, t, _ in cols)
        f.write("CREATE TABLE `%s` (\n%s,\n  PRIMARY KEY (`id`)\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;\n\n" % (name, body))
        f.write("--\n-- Dumping data for table `%s`\n--\n\nLOCK TABLES `%s` WRITE;\n/*!40000 ALTER TABLE `%s` DISABLE KEYS */;\n" % (name, name, name))
        for i in range(0, len(rows), 150):
            chunk = rows[i:i + 150]
            f.write("INSERT INTO `%s` VALUES %s;\n" % (name, ",".join("(" + ",".join(my_lit(v) for v in r) + ")" for r in chunk)))
        f.write("/*!40000 ALTER TABLE `%s` ENABLE KEYS */;\nUNLOCK TABLES;\n\n" % name)
    f.write("/*!40014 SET FOREIGN_KEY_CHECKS=@OLD_FOREIGN_KEY_CHECKS */;\n\n-- Dump completed\n")

db = sqlite3.connect(":memory:")
for name, cols, rows in TABLES:
    db.execute("CREATE TABLE %s (%s)" % (name, ", ".join("%s %s%s" % (c, st, " PRIMARY KEY" if c == "id" else "") for c, _, st in cols)))
    db.executemany("INSERT INTO %s VALUES (%s)" % (name, ",".join("?" * len(cols))), [tuple(int(v) if isinstance(v, bool) else v for v in r) for r in rows])
db.commit()
with open(os.path.join(HERE, "shop.sqlite.sql"), "w", newline="\n") as f:
    for line in db.iterdump():
        f.write(line + "\n")
print("customers=%d orders=%d payments=%d tickets=%d users=%d sessions=%d" % (len(customers), len(orders), len(payments), len(tickets), len(users), len(sessions)))
