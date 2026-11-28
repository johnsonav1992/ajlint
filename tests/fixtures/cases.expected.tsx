function toast(error: string) {
  if (error) return {
    text: error,
    tone: 'error',
  };

  const statuses = [
    'draft',
    'sent',
    'paid',
  ];

  let [
    ,
    a,
    b,
  ] = pair;

  const [
    first,
    ,
    third,
  ] = list;

  const opts = {
    method: 'GET',
    headers: {
      a: 1,
      b: 2,
    },
  };

  const cb = ({
      a,
      b,
  }: Props) => a + b;

  const long = ({
      someVeryLongPropertyName,
      anotherVeryLongPropertyName,
  }: SomeLongPropsType): ReturnType => null;

  // @ts-expect-error legacy
  const guarded = { x: makeThing(), y: [1, 2].map((n) => n * 2), zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz: 1 };

  const z = {
    ok: true,
    run: () => 1,
  };

  return z;
}

const el = (
  <Box
    sx={{
      p: 2,
      m: 1,
    }}
    items={[
      a,
      b,
    ]}
  />
);

const el2 = (
  <Box
    sx={{
      p: 2,
      m: 1,
      onX: () => 1,
    }}
    items={[
      a,
      b,
    ]}
  >
    <Child />
  </Box>
);

test('x', () => {
  const user = makeUser();

  render(user);
  click();

  expect(screen.getByText('hi')).toBeTruthy();
  expect(user.calls).toEqual([
    1,
    2,
  ]);
});

const one = (
  <Button onClick={go}>
    Go
  </Button>
);

const two = (
  <Button
    variant="primary"
    onClick={go}
  >
    Go
  </Button>
);

const selfClosing = (
  <Input<string>
    value={v}
    onChange={(e) => set(e.target.value)}
    disabled
  />
);

const nested = (
  <Card
    title="Hi"
    footer={<Link
      href="/"
      external
    />}
  >
    <Item
      id={1}
      label="One"
    />
  </Card>
);

const frag = (
  <>
    {
      list.map((i) => (
        <li key={i}>
          {i}
        </li>
      ))
    }
  </>
);

const spaced = <b> keep space</b>;

render(
  <Widget
    id="1"
    tags={tags}
  />,
);

const grouped = (
  <Box
    a={1}
    b={2}
  />
);

// @ts-expect-error legacy props
const guardedJsx = <Old a={1} b={2}><span /></Old>;

export function Table<
  Row,
  Key extends string = string,
>(handle: Handle<Row>) {
  return handle;
}
