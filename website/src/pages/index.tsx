import React, {useEffect, useState} from 'react';
import clsx from 'clsx';
import Link from '@docusaurus/Link';
import useDocusaurusContext from '@docusaurus/useDocusaurusContext';
import Layout from '@theme/Layout';
import CodeBlock from '@theme/CodeBlock';
import Heading from '@theme/Heading';

import styles from './index.module.css';

const GITHUB_REPO = 'moritz-wundke/rigor';
const GITHUB_URL = `https://github.com/${GITHUB_REPO}`;

function GitHubStarButton(): React.ReactElement {
  const [stars, setStars] = useState<number | null>(null);

  useEffect(() => {
    let cancelled = false;
    fetch(`https://api.github.com/repos/${GITHUB_REPO}`)
      .then((res) => (res.ok ? res.json() : null))
      .then((data) => {
        if (!cancelled && data && typeof data.stargazers_count === 'number') {
          setStars(data.stargazers_count);
        }
      })
      .catch(() => {
        // Offline or private repo: render clean Star button without count
      });
    return () => {
      cancelled = true;
    };
  }, []);

  return (
    <a
      className={styles.githubStarBtn}
      href={GITHUB_URL}
      target="_blank"
      rel="noopener noreferrer"
      aria-label="Star moritz-wundke/rigor on GitHub">
      <span className={styles.githubStarMain}>
        <svg
          viewBox="0 0 16 16"
          width="16"
          height="16"
          aria-hidden="true"
          className={styles.githubIcon}>
          <path
            fill="currentColor"
            d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38
            0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01
            1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95
            0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68
            0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15
            0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013
            8.013 0 0 0 16 8c0-4.42-3.58-8-8-8Z"
          />
        </svg>
        <span>Star</span>
      </span>
      <span className={styles.githubStarCount}>
        {stars !== null ? stars.toLocaleString() : '★'}
      </span>
    </a>
  );
}

function HeroSection(): React.ReactElement {
  return (
    <header className={styles.heroBanner}>
      <div className={styles.heroGlow} aria-hidden="true" />
      <div className="container">
        <div className={styles.heroGrid}>
          <div className={styles.heroCopy}>
            <div className={styles.eyebrow}>
              <span className={styles.eyebrowDot} />
              Process-in-the-Loop Verification · Rust · &lt;1ms Gates
            </div>
            <Heading as="h1" className={styles.heroTitle}>
              Stop hoping prompts stick.{' '}
              <span className={styles.heroAccent}>
                Verify inside the AI loop.
              </span>
            </Heading>
            <p className={styles.heroSubtitle}>
              Rigor runs sub-millisecond deterministic gates directly inside your
              coding agents and LLM calls—combining <strong>built-in rule packs</strong>{' '}
              (code &amp; Unity architecture, security/PII, schemas, safe SQL) with{' '}
              <strong>pluggable scripts, toolchains, and sandboxed Wasm validators</strong>{' '}
              so broken outputs self-heal before they ever leave the loop.
            </p>

            <div className={styles.ctaRow}>
              <Link
                className={clsx('button button--primary button--lg', styles.primaryCta)}
                to="/docs/quickstart">
                Get Started — 5 min ⏱️
              </Link>
              <Link
                className={clsx('button button--secondary button--lg', styles.secondaryCta)}
                to="/docs">
                Explore Docs
              </Link>
              <GitHubStarButton />
            </div>

            <div className={styles.statRow}>
              <div className={styles.statItem}>
                <strong>~0 tok</strong>
                <span>Lazy-gate prompt overhead</span>
              </div>
              <div className={styles.statDivider} />
              <div className={styles.statItem}>
                <strong>&lt;1 ms</strong>
                <span>Built-in packs &amp; Wasm plugins</span>
              </div>
              <div className={styles.statDivider} />
              <div className={styles.statItem}>
                <strong>14× cheaper</strong>
                <span>Verified outputs vs. raw frontier</span>
              </div>
            </div>
          </div>

          <div className={styles.heroTerminal} aria-label="Rigor loop terminal preview">
            <div className={styles.terminalHeader}>
              <span className={clsx(styles.dot, styles.dotRed)} />
              <span className={clsx(styles.dot, styles.dotYellow)} />
              <span className={clsx(styles.dot, styles.dotGreen)} />
              <span className={styles.terminalTitle}>rigor — Generate → Validate → Repair</span>
            </div>
            <pre className={styles.terminalBody}>
              <code>
                <span className={styles.termDim}>$</span> rigor init --preset auto &amp;&amp; rigor install --all{'\n'}
                <span className={styles.termOk}>[RIGOR]</span> Wired Claude Code, Cursor, Codex, Gemini &amp; MCP{'\n\n'}
                <span className={styles.termDim}># Attempt 1 — Agent emits broken EUR invoice &amp; unsafe SQL</span>{'\n'}
                <span className={styles.termFail}>[RIGOR L2] ✗ Failed (2 issues, 340µs):</span>{'\n'}
                {'  '}• <span className={styles.termWarn}>[rhai]</span> EUR invoices require an explicit vat_rate{'\n'}
                {'  '}• <span className={styles.termWarn}>[sql]</span>{'  '}destructive `DROP TABLE` disallowed by policy{'\n\n'}
                <span className={styles.termDim}># Attempt 2 — Surgical repair diagnostic fed back in-loop</span>{'\n'}
                <span className={styles.termOk}>[RIGOR L2] ✓ Verified (280µs)</span>{'\n'}
                <span className={styles.termAccent}>↳ Captured 1 verified (rejected, chosen) DPO pair in .rigor/telemetry.db</span>
              </code>
            </pre>
          </div>
        </div>
      </div>
    </header>
  );
}

type FeatureItem = {
  badge: string;
  title: string;
  description: string;
};

const FEATURES: FeatureItem[] = [
  {
    badge: '0-Token Lazy Gates',
    title: 'Zero Prompt Bloat + Adaptive Micro-Hints',
    description:
      'Stop paying thousands of tokens on every turn for CLAUDE.md rules models still ignore. Rules cost 0 prompt tokens until a chronic blind spot (>=40% fail rate) triggers a ~35-token hint that decays back to 0 once fixed.',
  },
  {
    badge: 'Pluggable Rule Engine',
    title: 'Built-In Domain Packs & Custom Wasm Plugins',
    description:
      'Ship immediately with built-in packs—multi-language AST & architecture rules, Unity hot-loop & .asmdef gates, secret/PII scanners, safe SQL, and JSON Schema—then extend to any domain via Rhai scripts, CLI toolchains, or sandboxed WebAssembly plugins.',
  },
  {
    badge: '4 Drop-In Surfaces',
    title: 'Agent Hooks, SSE Proxy, MCP & CI Choreography',
    description:
      'One rigor.toml powers lifecycle hooks for Claude/Cursor/Codex/Gemini, a Hold-and-Verify OpenAI & Anthropic HTTP/SSE proxy, a stdio MCP server, and multi-stage [[stages]] pipelines.',
  },
  {
    badge: 'Self-Improving Loop',
    title: 'Smart Escalation, DPO Export & Wasm Distillation',
    description:
      'Keep fast models on easy work and auto-escalate to frontier models in L3/L4 only when stuck. Every self-healed retry records verified (rejected, chosen) DPO/SFT pairs and can be distilled into Wasm packs.',
  },
];

function FeaturesSection(): React.ReactElement {
  return (
    <section className={styles.featuresSection}>
      <div className="container">
        <div className={styles.sectionHeader}>
          <Heading as="h2" className={styles.sectionTitle}>
            Deterministic engineering rigor for probabilistic models
          </Heading>
          <p className={styles.sectionSubtitle}>
            Move invariants out of fragile system prompts and into sub-millisecond runtime gates.
          </p>
        </div>
        <div className={styles.featureGrid}>
          {FEATURES.map((item) => (
            <div key={item.title} className={styles.featureCard}>
              <span className={styles.featureBadge}>{item.badge}</span>
              <Heading as="h3" className={styles.featureTitle}>
                {item.title}
              </Heading>
              <p className={styles.featureDesc}>{item.description}</p>
            </div>
          ))}
        </div>
      </div>
    </section>
  );
}

const QUICK_COMMANDS = `# 1. Install the single static binary
cargo install --git https://github.com/moritz-wundke/rigor rigor-cli

# 2. Auto-detect your repo stack & wire up Claude, Cursor, Codex, Gemini + MCP
rigor init --preset auto
rigor install --all

# 3. Validate files/directories offline (<1ms) or start the Hold-and-Verify proxy
rigor validate src/
rigor proxy --port 8787`;

function QuickInstallSection(): React.ReactElement {
  return (
    <section className={styles.quickSection}>
      <div className="container">
        <div className={styles.quickCard}>
          <div className={styles.quickCopy}>
            <Heading as="h2" className={styles.quickTitle}>
              Up and verifying in 3 commands
            </Heading>
            <p className={styles.quickDesc}>
              Offline checks and coding-agent hooks require zero API keys or network calls.
              Add BYOK credentials or local Ollama whenever you want closed-loop proxy repair.
            </p>
            <div className={styles.quickActions}>
              <Link className="button button--primary button--lg" to="/docs/quickstart">
                Follow the 5-Minute Walkthrough →
              </Link>
              <Link className="button button--outline button--secondary button--lg" to="/docs/modes">
                See All 4 Operating Modes
              </Link>
            </div>
          </div>
          <div className={styles.quickCode}>
            <CodeBlock language="bash">{QUICK_COMMANDS}</CodeBlock>
          </div>
        </div>
      </div>
    </section>
  );
}

export default function Home(): React.ReactElement {
  const {siteConfig} = useDocusaurusContext();
  return (
    <Layout
      title="Deterministic Process-in-the-Loop AI Verification"
      description={siteConfig.tagline}>
      <HeroSection />
      <main>
        <FeaturesSection />
        <QuickInstallSection />
      </main>
    </Layout>
  );
}
