function Card() {
  return (
    <section>
      <div
        mix={
          css({
            padding: `${theme.space[3.5]} ${theme.space[6]}`,
            borderTop: `1px solid ${theme.color.border.subtle}`,
          })
        }
      >
        {footer}
      </div>
      {
        header && (
          <CardHeader
            id={titleId}
            {...header}
            href={href}
            divided={children !== undefined}
          />
        )
      }
    </section>
  );
}

const query = <Query id={1} text={`
  select *
  from users
`} />;

const page = (
  <Layout
    header={
      shown && (
        <RecordHeading
          title={shown.owner}
          subtitle={shown.address}
        />
      )
    }
  />
);
