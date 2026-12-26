import type { ReactNode } from 'react';
import Link from '@docusaurus/Link';
import Translate, { translate } from '@docusaurus/Translate';
import useDocusaurusContext from '@docusaurus/useDocusaurusContext';
import Layout from '@theme/Layout';
import CodeBlock from '@theme/CodeBlock';
import Heading from '@theme/Heading';

import styles from './index.module.css';

const HERO_SNIPPET = `parso::parser! {
    calc {
        ws  = [' ' '\\n'];
        Num = ['0'..='9']+;
        start expr;
        rule expr {
            left { expr "+" expr = "add", expr "-" expr = "sub" }
            left { expr "*" expr = "mul" }
            Num          = "num",
            "(" expr ")" = "paren",
        }
    }
}

let tree = calc::parse("2 * (3 + 4) - 1")?;
assert_eq!(tree.span().range(), 0..15);`;

type Pillar = {
  title: ReactNode;
  description: ReactNode;
};

const PILLARS: Pillar[] = [
  {
    title: (
      <Translate id="home.pillar.checked.title">Checked Before It Runs</Translate>
    ),
    description: (
      <Translate id="home.pillar.checked.desc">
        Ambiguous grammars, overlapping tokens, and non-reversible lexers are
        refused at compile time (or Handle::build) with the exact input that
        breaks them.
      </Translate>
    ),
  },
  {
    title: (
      <Translate id="home.pillar.fast.title">Fast by Construction</Translate>
    ),
    description: (
      <Translate id="home.pillar.fast.desc">
        Generated structured walks, direct-coded LR(1), zero-copy slices, and an
        optional Cranelift JIT keep declarative parsers close to hand-written
        speed.
      </Translate>
    ),
  },
  {
    title: (
      <Translate id="home.pillar.unified.title">One Engine, Every Layer</Translate>
    ),
    description: (
      <Translate id="home.pillar.unified.desc">
        Typed formats, log record scanning, custom DSL macros, and runtime
        grammars share one structured parso::Error and one Limits safety model.
      </Translate>
    ),
  },
  {
    title: (
      <Translate id="home.pillar.safe.title">Safe & Formally Verified</Translate>
    ),
    description: (
      <Translate id="home.pillar.safe.desc">
        Heap-backed stacks and default nesting limits stop stack-overflow DoS.
        Core crates forbid unsafe code and prove key invariants with Verus and
        Kani.
      </Translate>
    ),
  },
];

type Layer = {
  tag: string;
  title: ReactNode;
  description: ReactNode;
  to: string;
  cta: ReactNode;
};

const LAYERS: Layer[] = [
  {
    tag: 'features = ["json", "toml", "xml", ...]',
    title: (
      <Translate id="home.layer.formats.title">Typed Data Formats</Translate>
    ),
    description: (
      <Translate id="home.layer.formats.desc">
        Derive readers and writers for JSON, XML, TOML, MessagePack, CBOR, BSON,
        DER/X.509, Protobuf, HTTP/1, and Nix with format-isolated attributes and
        depth limits everywhere.
      </Translate>
    ),
    to: '/docs/backend/formats-and-serde',
    cta: <Translate id="home.layer.formats.cta">Read formats guide →</Translate>,
  },
  {
    tag: '#[derive(Scan, Print)]',
    title: (
      <Translate id="home.layer.records.title">Logs & CSV Records</Translate>
    ),
    description: (
      <Translate id="home.layer.records.desc">
        Parse access logs, structured text lines, and typed CSV with
        compile-time unambiguity checks, zero-copy slices, and multi-core
        splitting.
      </Translate>
    ),
    to: '/docs/backend/logs-and-records',
    cta: <Translate id="home.layer.records.cta">Read records guide →</Translate>,
  },
  {
    tag: 'parso::parser! { ... }',
    title: (
      <Translate id="home.layer.dsl.title">Custom Grammars & DSLs</Translate>
    ),
    description: (
      <Translate id="home.layer.dsl.desc">
        Write tokens and rules once to get a typed AST, lossless byte-exact CST,
        error recovery, single-pass semantics, or typestate pull readers.
      </Translate>
    ),
    to: '/docs/guides/first-parser',
    cta: <Translate id="home.layer.dsl.cta">Build your first parser →</Translate>,
  },
  {
    tag: 'Handle::build + parso::jit::Cranelift',
    title: (
      <Translate id="home.layer.runtime.title">Runtime Grammars & JIT</Translate>
    ),
    description: (
      <Translate id="home.layer.runtime.desc">
        Load user-defined .parso schemas at runtime with DoS-bounded checking,
        introspection, extension, and optional Cranelift compilation.
      </Translate>
    ),
    to: '/docs/backend/runtime-pipelines',
    cta: <Translate id="home.layer.runtime.cta">Explore runtime pipelines →</Translate>,
  },
];

function HomepageHero() {
  return (
    <header className={styles.hero}>
      <div className="container">
        <div className={styles.heroGrid}>
          <div>
            <span className={styles.eyebrow}>
              <Translate id="home.hero.eyebrow">
                Pre-alpha Rust parsing framework
              </Translate>
            </span>
            <Heading as="h1" className={styles.heroTitle}>
              <Translate id="home.hero.title">
                Expressive. Fast. Proven unambiguous.
              </Translate>
            </Heading>
            <p className={styles.heroSubtitle}>
              <Translate id="home.hero.subtitle">
                Parso builds checked lexers and LR(1) parsers at compile time or
                at runtime—powering typed data formats, log scanners, custom
                DSLs, and JIT-compiled ingestion pipelines.
              </Translate>
            </p>
            <div className={styles.buttons}>
              <Link className="button button--primary button--lg" to="/docs/intro">
                <Translate id="home.hero.cta.start">Get Started</Translate>
              </Link>
              <Link
                className={`button button--outline button--lg ${styles.secondaryBtn}`}
                to="/docs/reference/parser-macro">
                <Translate id="home.hero.cta.ref">parser! Guide</Translate>
              </Link>
            </div>
          </div>

          <div className={styles.codeCard}>
            <div className={styles.codeHeader}>
              <span>src/calc.rs</span>
              <span>parso::parser!</span>
            </div>
            <CodeBlock language="rust">{HERO_SNIPPET}</CodeBlock>
          </div>
        </div>
      </div>
    </header>
  );
}

export default function Home(): ReactNode {
  const { siteConfig } = useDocusaurusContext();
  return (
    <Layout
      title={siteConfig.title}
      description={translate({
        id: 'home.meta.description',
        message:
          'Checked lexers, LR(1) parsers, typed data formats, log scanning, and runtime JIT grammars for Rust.',
      })}>
      <HomepageHero />
      <main>
        <section className={styles.section}>
          <div className="container">
            <div className={styles.sectionHeading}>
              <Heading as="h2">
                <Translate id="home.pillars.heading">Why Parso?</Translate>
              </Heading>
              <p>
                <Translate id="home.pillars.subheading">
                  Stop choosing between hand-written speed, parser ergonomics,
                  and structural safety.
                </Translate>
              </p>
            </div>
            <div className={styles.pillarGrid}>
              {PILLARS.map((item, idx) => (
                <div key={idx} className={styles.pillarCard}>
                  <Heading as="h3">{item.title}</Heading>
                  <p>{item.description}</p>
                </div>
              ))}
            </div>
          </div>
        </section>

        <section className={styles.sectionAlt}>
          <div className="container">
            <div className={styles.sectionHeading}>
              <Heading as="h2">
                <Translate id="home.layers.heading">Pick the layer you need</Translate>
              </Heading>
              <p>
                <Translate id="home.layers.subheading">
                  Every layer sits on the same checked engine and reports the
                  same structured errors.
                </Translate>
              </p>
            </div>
            <div className={styles.layerGrid}>
              {LAYERS.map((layer) => (
                <Link key={layer.to} className={styles.layerCard} to={layer.to}>
                  <span className={styles.layerTag}>{layer.tag}</span>
                  <Heading as="h3">{layer.title}</Heading>
                  <p>{layer.description}</p>
                  <span className={styles.layerLink}>{layer.cta}</span>
                </Link>
              ))}
            </div>
          </div>
        </section>
      </main>
    </Layout>
  );
}
