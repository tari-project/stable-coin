// Sign with a key that holds the treasurer role.
fn main() {
    let account = var!["account"];
    let sc = var!["sc"];
    let coins = sc.withdraw(amount!(1000000000));
    account.deposit(coins);
}
