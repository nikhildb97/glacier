"use client";

import { useState, type FormEvent } from "react";

const useCaseOptions = [
  "Product advertising",
  "Social media content",
  "Cinematic / brand films",
  "Animation & motion graphics",
  "E-commerce & retail",
  "Real estate",
  "Gaming & trailers",
  "Other",
];

const volumeOptions = [
  "Under 50 / month",
  "50–200 / month",
  "200–1,000 / month",
  "1,000–5,000 / month",
  "5,000+ / month",
];

export function WaitlistSection() {
  const [submitted, setSubmitted] = useState(false);

  const handleSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    setSubmitted(true);
  };

  return (
    <section className="waitlist-section" id="waitlist">
      <div className="waitlist-copy">
        <p className="eyebrow">Pilot Program</p>
        <h2>Join the Glacier AI pilot.</h2>
        <p>
          We are onboarding creators, agencies, and AI teams who want smarter video model
          selection, lower generation costs, and better output quality. Zero generation spend
          required to evaluate.
        </p>
      </div>

      <div className="waitlist-form-wrap">
        {submitted ? (
          <div className="waitlist-success">
            <span className="waitlist-success-icon">✓</span>
            <h3>You&apos;re on the list.</h3>
            <p>
              We&apos;ll reach out within 48 hours with pilot access details. In the meantime,
              explore the full recommendation demo above.
            </p>
          </div>
        ) : (
          <form className="waitlist-form" onSubmit={handleSubmit}>
            <div className="waitlist-field-row">
              <div className="waitlist-field">
                <label htmlFor="wl-name">Name</label>
                <input id="wl-name" type="text" placeholder="Your name" required />
              </div>
              <div className="waitlist-field">
                <label htmlFor="wl-email">Email</label>
                <input id="wl-email" type="email" placeholder="you@company.com" required />
              </div>
            </div>
            <div className="waitlist-field">
              <label htmlFor="wl-company">Company</label>
              <input id="wl-company" type="text" placeholder="Company or studio name" />
            </div>
            <div className="waitlist-field">
              <label htmlFor="wl-usecase">Primary use case</label>
              <select id="wl-usecase" required>
                <option value="">Select a use case</option>
                {useCaseOptions.map((opt) => (
                  <option key={opt} value={opt}>
                    {opt}
                  </option>
                ))}
              </select>
            </div>
            <div className="waitlist-field">
              <label htmlFor="wl-volume">Monthly generation volume</label>
              <select id="wl-volume">
                <option value="">Select volume</option>
                {volumeOptions.map((opt) => (
                  <option key={opt} value={opt}>
                    {opt}
                  </option>
                ))}
              </select>
            </div>
            <button className="button primary waitlist-submit" type="submit">
              Request Pilot Access
            </button>
          </form>
        )}
      </div>
    </section>
  );
}
