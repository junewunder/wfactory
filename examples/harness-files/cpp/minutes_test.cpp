double minutes(double hours) {
    return hours * 60;
}

int main() {
    return minutes(0.5) == 30 ? 0 : 1;
}
